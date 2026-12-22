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
        viewer.run.files[&0]
            .result
            .as_ref()
            .unwrap()
            .histogram
            .channels,
        expected.histogram.channels
    );
}

#[tokio::test]
async fn inspect_unchecked_file_without_a_chart_preserves_batch_state() {
    let mut viewer = selected_point().await;
    let node = viewer.catalog.selected_files()[0].0;
    let _ = viewer.update(Message::Catalog(0, catalog::Message::Deselect));
    assert!(viewer.inspect_path().is_none());
    let _ = viewer.update(Message::Catalog(
        0,
        catalog::Message::Tree(iced_cube::tree::Event::Activate(node)),
    ));
    let _open = viewer.update(Message::Inspect);
    assert!(viewer.preview.is_some());
    let _ = viewer.update(Message::Apply);
    let _ = viewer.update(Message::Reload);
    assert_eq!(viewer.catalog_id, 0);
    assert!(viewer.run.loading.is_none());
    assert!(viewer.catalog.selected().is_empty());
    let _ = viewer.update(Message::Back);
    assert!(viewer.preview.is_none());
    assert!(viewer.chart.is_none());
}

#[tokio::test]
async fn failed_open_returns_to_batch_and_cannot_poison_a_new_inspection() {
    let mut viewer = selected_point().await;
    let batch = viewer.update(Message::Apply);
    deliver(&mut viewer, batch).await;
    let dir = tempfile::tempdir().unwrap();
    let task = viewer.inspect_band(dir.path().join("missing.df"), None);
    let failed = viewer.chart_id;
    deliver(&mut viewer, task).await;
    assert!(viewer.preview.as_ref().unwrap().error.is_some());
    assert!(viewer.chart.is_none());
    let _ = viewer.update(Message::Back);
    assert!(viewer.can_export());
    let _open = viewer.update(Message::Inspect);
    let _ = viewer.update(Message::Inspection(
        failed,
        crate::inspection::Event::Failed("late".into()),
    ));
    assert!(viewer.preview.as_ref().unwrap().error.is_none());
    let _ = viewer.update(Message::Back);
    assert!(viewer.can_export());
}

#[tokio::test]
async fn frame_is_not_exportable_and_cannot_replace_a_later_plot() {
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    assert!(!viewer.can_export());
    deliver(&mut viewer, task).await;
    assert!(viewer.can_export());
    let task = viewer.update(Message::Inspect);
    let mut stream = into_stream(task).unwrap();
    let mut seen = Vec::new();
    while let Some(action) = stream.next().await {
        if let Action::Output(msg) = action {
            if let Message::Inspection(_, crate::inspection::Event::Frame(frame)) = &msg {
                seen.push(frame.index);
            }
            let _ = viewer.update(msg);
            let preview = viewer.preview.as_ref().unwrap();
            assert!(preview.error.is_none(), "{:?}", preview.error);
            if seen == [0] {
                for index in 1..31 {
                    let _ = viewer.update(Message::Seek(index));
                }
            } else if seen.len() == 2 {
                assert!(viewer.chart.is_none(), "do not paint intermediate frames");
            } else if seen.len() == 3 {
                break;
            }
        }
    }
    assert_eq!(seen, [0, 1, 30]);
    assert!(!viewer.can_export());
    assert!(viewer.chart.is_some());
    let _ = viewer.update(Message::Back);
    assert!(stream.next().await.is_none());
    let _ = viewer.update(Message::Mode(Mode::Ppv));
    let frame = viewer.update(Message::Inspect);
    let _ = viewer.update(Message::Back);
    let _ = viewer.update(Message::Mode(Mode::Ppt));
    deliver(&mut viewer, frame).await;
    assert!(viewer.can_export());
    assert_eq!(viewer.mode, Mode::Ppt);
}

#[tokio::test]
async fn show_first_batch_result_before_processing_finishes() {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../numass-processing/resources/test");
    let (mut viewer, list) = Viewer::new(root, Source::default());
    deliver(&mut viewer, list).await;
    let _ = viewer.update(Message::Catalog(0, catalog::Message::SelectVisible));
    let mut stream = into_stream(viewer.update(Message::Apply)).unwrap();
    assert_eq!(viewer.run.files.len(), 2);
    let Some(Action::Output(first)) = stream.next().await else {
        panic!("missing point")
    };
    let _ = viewer.update(first);
    assert_eq!(viewer.run.finished(), 1);
    assert!(viewer.chart.is_some(), "first point should be visible");
    assert!(!viewer.can_export());
    assert!(viewer.inspect_path().is_none());
    while let Some(Action::Output(msg)) = stream.next().await {
        let _ = viewer.update(msg);
    }
    assert_eq!(viewer.run.finished(), 2);
    assert!(viewer.can_export());
}

#[tokio::test]
async fn tree_checkboxes_hide_and_restore_cached_results_in_all_modes() {
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    deliver(&mut viewer, task).await;
    for mode in [Mode::Histogram, Mode::Ppt, Mode::Ppv] {
        let _ = viewer.update(Message::Mode(mode));
        let _ = viewer.update(Message::Catalog(0, catalog::Message::Deselect));
        assert!(
            viewer.chart.is_none(),
            "unchecked point visible in {mode:?}"
        );
        assert_eq!(viewer.run.finished(), 1);
        let check = catalog::Message::Tree(iced_cube::tree::Event::Check(0, true));
        assert_eq!(viewer.update(Message::Catalog(0, check)).units(), 0);
        assert!(viewer.chart.is_some());
        assert!(viewer.inspect_path().is_some());
    }
}

// Feed one cached fixture into the UI in reverse order, without polling the
// batch task or doing any I/O for the synthetic file names.
pub(super) async fn cached_batch(count: usize) -> Viewer {
    use numass_processing::storage::FSRepr;
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../numass-processing/resources/test/p1(10s)(HV1=5000)+overflow.df");
    let result = Arc::new(
        load::histogram(&path, &ViewerState::default())
            .await
            .unwrap(),
    );
    let (mut viewer, _) = Viewer::new(PathBuf::new(), Source::default());
    let mut root = FSRepr::new(PathBuf::new());
    if let FSRepr::Directory { children, .. } = &mut root {
        children.extend((0..count).rev().map(|i| {
            Ok(FSRepr::File {
                path: format!("p{i}(30s)(HV1=14000).df").into(),
                modified: std::time::SystemTime::UNIX_EPOCH,
            })
        }));
    }
    let _ = viewer.update(Message::Catalog(0, catalog::Message::Listed(0, Ok(root))));
    let _ = viewer.update(Message::Catalog(0, catalog::Message::SelectVisible));
    let _pending = viewer.update(Message::Apply);
    for index in (0..count).rev() {
        let _ = viewer.update(Message::Loaded(viewer.run.id, index, Ok(result.clone())));
    }
    viewer
}

#[tokio::test]
async fn side_panels_toggle_independently_without_resetting_the_plot() {
    let mut viewer = cached_batch(2).await;
    let id = viewer.chart_id;
    let mut toggle = |message, expected| {
        let _ = viewer.update(message);
        let mut widths = [0.; 3];
        let grid = &viewer.panes.grid;
        // Compare width ratios independently of the half-gutter consumed by each split.
        let regions = grid
            .layout()
            .pane_regions(0., 160., iced::Size::new(1256., 700.));
        for (pane, panel) in grid.iter() {
            let index = match panel {
                panels::Panel::Catalog => 0,
                panels::Panel::Chart => 1,
                panels::Panel::Parameters => 2,
            };
            widths[index] = regions[pane].width;
        }
        assert_eq!(widths.map(|width| width > 0.), expected);
        assert_eq!(viewer.chart_id, id);
        let _ = viewer.view();
        widths
    };
    let right = toggle(Message::ToggleFiles, [false, true, true]);
    let full = toggle(Message::ToggleSettings, [false, true, false]);
    assert_eq!(full[1], 1256.);
    let left = toggle(Message::ToggleFiles, [true, true, false]);
    let both = toggle(Message::ToggleSettings, [true, true, true]);
    assert!((both[0] - left[0]).abs() <= 1.);
    assert!((both[2] - right[2]).abs() <= 1.);
}

#[tokio::test]
async fn histogram_legend_starts_collapsed_for_files_and_channels() {
    for count in [1, 2] {
        let mut viewer = cached_batch(count).await;
        assert!(!viewer.legend_open);
        let chart = viewer.chart.as_ref().unwrap();
        if count == 1 {
            assert!(!chart.series_lines.is_empty());
        } else {
            assert_eq!(chart.batch_lines.len(), count);
        }
        let _ = viewer.update(Message::ToggleLegend);
        assert!(viewer.legend_open);
        let _ = viewer.view();
    }
}

#[tokio::test]
async fn legend_counts_each_file_and_channel_in_the_half_open_band() {
    use numass_processing::histogram::PointHistogram;
    let mut viewer = cached_batch(2).await;
    let mut point = viewer.run.files[&0].result.as_deref().unwrap().clone();
    point.histogram = PointHistogram::new(0.0..3.0, 3);
    point.histogram.add_batch(0, vec![0.5, 0.5, 1.5]);
    point.histogram.add_batch(2, vec![0.5, 2.5]);
    let _pending = viewer.update(Message::Apply);
    let id = viewer.run.id;
    let _ = viewer.update(Message::Loaded(id, 0, Ok(Arc::new(point.clone()))));
    assert_eq!(viewer.run.files[&0].selected_events(None), None);
    let _ = viewer.update(Message::HistogramBand(viewer.chart_id, Some(0.5..1.5)));
    assert_eq!(viewer.run.files[&0].selected_events(None), Some(3));
    point.histogram.add(2, 0.5);
    let _ = viewer.update(Message::Loaded(id, 1, Ok(Arc::new(point))));
    assert_eq!(viewer.run.files[&1].selected_events(None), Some(4));
    let _ = viewer.update(Message::Catalog(
        0,
        catalog::Message::Tree(iced_cube::tree::Event::Check(
            viewer.run.files[&1].node,
            false,
        )),
    ));
    let chart = viewer.chart.as_ref().unwrap();
    let counts: Vec<_> = chart
        .series_lines
        .iter()
        .map(|line| viewer.run.files[&0].selected_events(line.channel))
        .collect();
    assert_eq!(counts, [Some(2), Some(1)]);
    let _ = viewer.update(Message::HistogramBand(viewer.chart_id, Some(4.0..5.0)));
    assert_eq!(viewer.run.files[&0].selected_events(Some(2)), Some(0));
    let _ = viewer.update(Message::HistogramBand(viewer.chart_id, None));
    assert_eq!(viewer.run.files[&0].selected_events(None), None);
}

#[tokio::test]
async fn last_checked_batch_point_shows_channels_without_losing_the_file_legend() {
    let mut viewer = cached_batch(2).await;
    let node = viewer.run.files[&1].node;
    let check = |enabled| {
        Message::Catalog(
            0,
            catalog::Message::Tree(iced_cube::tree::Event::Check(node, enabled)),
        )
    };
    let id = viewer.run.id;
    let _ = viewer.update(check(false));
    assert!(viewer.chart.as_ref().unwrap().batch_lines.is_empty());
    assert_eq!(viewer.saved_batch.as_ref().unwrap().batch_lines.len(), 2);
    assert_eq!(
        viewer.inspect_path(),
        Some(viewer.run.files[&0].path.as_path())
    );
    let _ = viewer.update(Message::Mode(Mode::Ppv));
    let _ = viewer.update(Message::Mode(Mode::Histogram));
    assert!(viewer.chart.as_ref().unwrap().batch_lines.is_empty());
    let _ = viewer.update(check(true));
    let lines = &viewer.chart.as_ref().unwrap().batch_lines;
    assert_eq!(lines.len(), 2);
    assert!(lines.values().all(|line| line.visible));
    assert_eq!(viewer.run.id, id);
}

#[tokio::test]
async fn legend_frame_returns_to_batch_and_ignores_late_reply() {
    let mut viewer = cached_batch(2).await;
    let selected = viewer.catalog.selected();
    let id = viewer.run.id;
    let _request = viewer.update(Message::InspectFile(id, 1));
    let request_id = viewer.chart_id;
    assert_eq!(
        viewer.preview.as_ref().unwrap().path,
        viewer.run.files[&1].path
    );
    let _ = viewer.update(Message::Back);
    let _ = viewer.update(Message::Inspection(
        request_id,
        crate::inspection::Event::Failed("late".into()),
    ));
    assert!(viewer.notice.is_empty());
    assert_eq!(viewer.run.id, id);
    assert_eq!(viewer.catalog.selected(), selected);
    assert_eq!(viewer.chart.as_ref().unwrap().batch_lines.len(), 2);
}

#[tokio::test]
async fn frame_keeps_the_batch_behind_the_channel_plot() {
    let mut viewer = cached_batch(2).await;
    let node = viewer.run.files[&1].node;
    let _ = viewer.update(Message::Catalog(
        0,
        catalog::Message::Tree(iced_cube::tree::Event::Check(node, false)),
    ));
    let _frame = viewer.update(Message::Inspect);
    assert!(viewer.preview.is_some());
    assert!(viewer.saved_batch.is_some());
    let _ = viewer.update(Message::Back);
    assert!(viewer.can_export());
    assert!(!viewer.saved_batch.as_ref().unwrap().batch_lines[&1].visible);
}

#[tokio::test]
async fn hidden_pending_results_stay_hidden_across_mode_changes() {
    let mut viewer = cached_batch(4).await;
    let point = viewer.run.files[&0].result.clone().unwrap();
    let _pending = viewer.update(Message::Apply);
    let id = viewer.run.id;
    let node = viewer.run.files[&1].node;
    let _ = viewer.update(Message::Catalog(
        0,
        catalog::Message::Tree(iced_cube::tree::Event::Check(node, false)),
    ));
    let _ = viewer.update(Message::Loaded(id, 1, Ok(point.clone())));
    assert!(!viewer.chart.as_ref().unwrap().batch_lines[&1].visible);
    let _ = viewer.update(Message::Mode(Mode::Ppt));
    assert!(viewer.chart.is_none());
    let _ = viewer.update(Message::Loaded(id, 3, Ok(point.clone())));
    assert!(viewer.chart.is_some());
    let _ = viewer.update(Message::Mode(Mode::Ppv));
    let _ = viewer.update(Message::Loaded(id, 0, Ok(point)));
    assert!(viewer.scatter_dirty);
    let _ = viewer.update(Message::FirstFrame);
    assert!(!viewer.scatter_dirty);
    assert!(viewer.chart.is_some());
    assert!(!viewer.can_export());
    let _ = viewer.update(Message::Loaded(id, 2, Err("read failed".into())));
    assert!(viewer.can_export());
    assert_eq!(viewer.run.points(&viewer.catalog).len(), 2);
    let _ = viewer.update(Message::Mode(Mode::Histogram));
    let lines = &viewer.chart.as_ref().unwrap().batch_lines;
    assert_eq!(lines.len(), 3);
    assert!(!lines[&1].visible);
}

#[tokio::test]
async fn large_batch_legend_preserves_tree_order_and_visibility() {
    let mut viewer = cached_batch(177).await;
    let lines = &viewer.chart.as_ref().unwrap().batch_lines;
    assert_eq!(lines.len(), 177);
    assert!(lines[&2].label.starts_with("3 · p2("));
    assert!(lines[&176].label.starts_with("177 · p176("));
    let color = lines[&176].color;
    let node = viewer.run.files[&176].node;
    let check = |enabled| {
        Message::Catalog(
            0,
            catalog::Message::Tree(iced_cube::tree::Event::Check(node, enabled)),
        )
    };
    let _ = viewer.update(check(false));
    assert!(!viewer.chart.as_ref().unwrap().batch_lines[&176].visible);
    assert_eq!(viewer.run.points(&viewer.catalog).len(), 176);
    let _ = viewer.update(Message::Mode(Mode::Ppv));
    let _ = viewer.update(Message::Mode(Mode::Histogram));
    assert!(!viewer.chart.as_ref().unwrap().batch_lines[&176].visible);
    let _ = viewer.update(check(true));
    let line = &viewer.chart.as_ref().unwrap().batch_lines[&176];
    assert!(line.visible);
    assert_eq!(line.color, color);
    assert_eq!(viewer.run.finished(), 177);
}

#[tokio::test]
async fn reload_prunes_only_missing_batch_files_including_pending_ones() {
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    let paths = ["p1", "p2", "p3", "p4", "p5"].map(|name| root.path().join(name));
    for path in &paths {
        fs::write(path, []).unwrap();
    }
    let point = cached_batch(1).await.run.files[&0].result.clone().unwrap();
    let (mut viewer, list) = Viewer::new(root.path().into(), Source::default());
    deliver(&mut viewer, list).await;
    let _ = viewer.update(Message::Catalog(0, catalog::Message::SelectVisible));
    let _pending = viewer.update(Message::Apply);
    let id = viewer.run.id;
    for index in [0, 2, 3] {
        let _ = viewer.update(Message::Loaded(id, index, Ok(point.clone())));
    }
    let chart = viewer.chart_id;
    let color = viewer.chart.as_ref().unwrap().batch_lines[&3].color;
    fs::remove_file(&paths[0]).unwrap();
    fs::remove_file(&paths[1]).unwrap();
    fs::write(root.path().join("p0"), []).unwrap();
    let list = viewer.update(Message::Reload);
    deliver(&mut viewer, list).await;
    assert_eq!(viewer.run.files.len(), 3);
    assert_eq!(viewer.run.finished(), 2);
    assert_eq!(viewer.catalog.selected(), paths[2..]);
    assert_eq!(viewer.chart_id, chart);
    let lines = &viewer.chart.as_ref().unwrap().batch_lines;
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[&3].color, color);
    let _ = viewer.update(Message::Loaded(id, 1, Ok(point.clone())));
    assert_eq!(viewer.run.finished(), 2);
    let _ = viewer.update(Message::Loaded(id, 4, Ok(point)));
    assert!(viewer.can_export());
    assert_eq!(viewer.run.points(&viewer.catalog).len(), 3);
    assert_eq!(viewer.chart.as_ref().unwrap().batch_lines.len(), 3);
    let _ = viewer.view();

    for (mode, path) in [(Mode::Ppt, &paths[2]), (Mode::Ppv, &paths[3])] {
        let _ = viewer.update(Message::Mode(mode));
        let chart = viewer.chart_id;
        fs::remove_file(path).unwrap();
        let list = viewer.update(Message::Reload);
        deliver(&mut viewer, list).await;
        assert_eq!(viewer.chart_id, chart, "lost the {mode:?} plot");
        assert!(viewer.chart.is_some());
    }
    assert_eq!(viewer.inspect_path(), Some(paths[4].as_path()));
    fs::remove_file(&paths[4]).unwrap();
    let list = viewer.update(Message::Reload);
    deliver(&mut viewer, list).await;
    assert!(viewer.chart.is_none());
    assert!(!viewer.can_export());
}

#[tokio::test]
async fn reload_keeps_checked_points_and_in_flight_processing() {
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    let id = viewer.run.id;
    let list = viewer.update(Message::Reload);
    assert_eq!(viewer.run.id, id);
    deliver(&mut viewer, list).await;
    deliver(&mut viewer, task).await;
    assert!(viewer.can_export());
    let chart = viewer.chart_id;
    let list = viewer.update(Message::Reload);
    deliver(&mut viewer, list).await;
    assert_eq!(viewer.chart_id, chart);
    assert!(viewer.can_export());
}

#[tokio::test]
async fn reload_distinguishes_a_failed_listing_from_a_deleted_root_file() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("p1");
    std::fs::write(&path, []).unwrap();
    let (mut viewer, list) = Viewer::new(path.clone(), Source::default());
    deliver(&mut viewer, list).await;
    let _ = viewer.update(Message::Catalog(0, catalog::Message::SelectVisible));
    let _pending = viewer.update(Message::Apply);
    let point = cached_batch(1).await.run.files[&0].result.clone().unwrap();
    let _ = viewer.update(Message::Loaded(viewer.run.id, 0, Ok(point)));
    let error = numass_processing::error::NumassError::data("offline");
    let _ = viewer.update(Message::Catalog(0, catalog::Message::Listed(0, Err(error))));
    assert!(viewer.can_export());
    std::fs::remove_file(&path).unwrap();
    let list = viewer.update(Message::Reload);
    deliver(&mut viewer, list).await;
    assert!(viewer.chart.is_none());
    assert!(viewer.catalog.selected().is_empty());
    std::fs::write(&path, []).unwrap();
    let list = viewer.update(Message::Reload);
    deliver(&mut viewer, list).await;
    let _ = viewer.update(Message::Catalog(
        viewer.catalog_id,
        catalog::Message::SelectVisible,
    ));
    assert_eq!(viewer.catalog.selected(), [path]);
    assert!(!viewer.can_export());
}

#[tokio::test]
async fn open_folder_discards_old_listing_and_pending_results() {
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    let old = viewer.run.id;
    let folder = tempfile::tempdir().unwrap();
    let list = viewer.update(Message::Folder(Some(folder.path().to_owned())));
    let _ = viewer.update(Message::Loaded(old, 0, Err("stale".into())));
    deliver(&mut viewer, task).await;
    deliver(&mut viewer, list).await;
    let _ = viewer.update(Message::Catalog(0, catalog::Message::SelectVisible));
    assert!(viewer.run.files.is_empty());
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
    assert_eq!(viewer.run.files.len(), 1);
    assert_eq!(
        viewer.run.files[&0]
            .result
            .as_ref()
            .unwrap()
            .histogram
            .x
            .len(),
        127
    );
    for mode in [Mode::Ppt, Mode::Ppv, Mode::Histogram] {
        assert_eq!(viewer.update(Message::Mode(mode)).units(), 0);
        assert!(viewer.chart.is_some());
        assert_eq!(viewer.run.applied.histogram.bins, 127);
        let _view = viewer.view();
    }
}
