use super::*;
use crate::app::{
    Mode, catalog, parameters,
    tests::{deliver, selected_point},
};
use iced::futures::{Stream, StreamExt};
use iced_runtime::task::into_stream;

async fn reply(
    viewer: &mut Viewer,
    stream: &mut (impl Stream<Item = iced_runtime::Action<Message>> + Unpin),
) -> Event {
    let next = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .unwrap();
    let Some(iced_runtime::Action::Output(Message::Inspection(id, event))) = next else {
        panic!("missing inspection event");
    };
    viewer.inspection_event(id, event.clone());
    event
}

async fn ready(
    viewer: &mut Viewer,
    stream: &mut (impl Stream<Item = iced_runtime::Action<Message>> + Unpin),
) {
    assert!(matches!(reply(viewer, stream).await, Event::Decode));
    assert!(matches!(reply(viewer, stream).await, Event::Prepare));
    assert!(matches!(reply(viewer, stream).await, Event::Ready(31)));
}

async fn open_batch_point(
    viewer: &mut Viewer,
) -> impl Stream<Item = iced_runtime::Action<Message>> + Unpin + use<> {
    let batch = viewer.update(Message::Apply);
    deliver(viewer, batch).await;
    let mut stream = into_stream(viewer.update(Message::Sample)).unwrap();
    ready(viewer, &mut stream).await;
    assert!(matches!(
        reply(viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(
        reply(viewer, &mut stream).await,
        Event::Selected(_)
    ));
    assert!(matches!(reply(viewer, &mut stream).await, Event::Frame(_)));
    stream
}

#[tokio::test]
async fn split_projects_applied_data_without_requesting_a_second_frame() {
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let chart = viewer.chart_id;
    let _ = viewer.update(Message::FirstFrame);
    let _ = viewer.update(Message::FirstFrame);
    let Event::Timeline {
        result: Ok(data), ..
    } = reply(&mut viewer, &mut stream).await
    else {
        panic!("expected a timeline, not a new processing pass");
    };
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(Some(data.events.len()), p.events);
    assert_eq!(data.domain, data.window);
    assert_eq!(viewer.chart_id, chart);
    viewer.seek(1);
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 1));
}

#[tokio::test]
async fn narrow_split_keeps_physical_frames_interactive_with_spectrum_and_log() {
    use iced::{Font, Pixels, Point, Renderer, Size, mouse};
    use iced_runtime::{
        UserInterface,
        core::{clipboard, renderer::Headless},
    };
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let _ = viewer.update(Message::FirstFrame);
    let Event::Timeline {
        result: Ok(data), ..
    } = reply(&mut viewer, &mut stream).await
    else {
        panic!()
    };
    assert!(!data.frames.is_empty());
    viewer.settings_open = true;
    viewer.spectrum_open = true;
    viewer.waveform.log_open = true;
    let mut renderer = Renderer::new(Font::DEFAULT, Pixels(16.), Some("tiny-skia"))
        .await
        .unwrap();
    let mut ui = UserInterface::build(
        viewer.view(),
        Size::new(1080., 734.),
        Default::default(),
        &mut renderer,
    );
    // Probe the track through real Iced hit testing, independent of the exact
    // bar heights and text wrapping on the current platform.
    for y in (100..400).step_by(8) {
        for x in (84..590).step_by(5) {
            let position = Point::new(x as f32, y as f32);
            let mut messages = Vec::new();
            let _ = ui.update(
                &[iced::Event::Mouse(mouse::Event::CursorMoved { position })],
                mouse::Cursor::Available(position),
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            if messages.iter().any(|m| {
                matches!(
                    m,
                    Message::Inspector(Action::Timeline(timeline::Control::Hover(
                        _,
                        Some(timeline::Target::Frame { channel: None, .. })
                    )))
                )
            }) {
                return;
            }
        }
    }
    panic!("no physical frame is reachable in narrow Split");
}

#[tokio::test]
async fn timeline_context_can_select_outside_an_empty_band_without_changing_it() {
    use timeline::Control::*;
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let band = Some(1e20..2e20);
    viewer.change_band(band.clone());
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events == 0));
    assert!(viewer.preview.as_ref().unwrap().nav.current.is_none());
    let _ = viewer.update(Message::FirstFrame);
    let Event::Timeline {
        revision,
        result: Ok(data),
    } = reply(&mut viewer, &mut stream).await
    else {
        panic!()
    };
    let index = data.events[0].frame.unwrap() as usize;
    assert!(!data.events[0].matched);
    viewer.inspector(Action::Timeline(Pick(revision, index)));
    assert_eq!(viewer.preview.as_ref().unwrap().nav.current, Some(index));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == index));
    viewer.inspector(Action::Timeline(Context(false)));
    let _ = viewer.update(Message::FirstFrame);
    let Event::Timeline {
        result: Ok(filtered),
        ..
    } = reply(&mut viewer, &mut stream).await
    else {
        panic!()
    };
    assert!(filtered.events.is_empty());
    assert_eq!(filtered.triggers.len(), data.triggers.len());
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(p.nav.target_position(), None);
    assert_eq!(p.band, band);
    assert_eq!(p.events, Some(0));
}

#[tokio::test]
async fn timeline_coalesces_zoom_and_keeps_the_camera_across_layouts() {
    use timeline::{Control::*, Layout};
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let _ = viewer.update(Message::FirstFrame);
    let Event::Timeline {
        result: Ok(full), ..
    } = reply(&mut viewer, &mut stream).await
    else {
        panic!()
    };
    for _ in 0..3 {
        viewer.inspector(Action::Timeline(Zoom(0.5, 0.5)));
        let _ = viewer.update(Message::FirstFrame);
    }
    assert!(viewer.preview.as_ref().unwrap().timeline.zoomed());
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Timeline { .. }
    ));
    let _ = viewer.update(Message::FirstFrame);
    let Event::Timeline {
        result: Ok(last), ..
    } = reply(&mut viewer, &mut stream).await
    else {
        panic!()
    };
    assert!(
        ((last.window.end - last.window.start) * 8 - (full.domain.end - full.domain.start)).abs()
            < 8
    );
    for layout in [Layout::Frame, Layout::Timeline, Layout::Split] {
        viewer.inspector(Action::Timeline(Show(layout)));
        let p = viewer.preview.as_ref().unwrap();
        assert!(!p.timeline_needed(&viewer.timeline));
        assert!(p.timeline.zoomed());
    }
    viewer.seek(1);
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
}

#[tokio::test]
async fn hover_coalesces_requests_and_never_changes_selection_or_diagnostics() {
    use timeline::{Control::*, Target};
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let _ = viewer.update(Message::FirstFrame);
    let Event::Timeline {
        revision,
        result: Ok(data),
    } = reply(&mut viewer, &mut stream).await
    else {
        panic!()
    };
    assert_eq!(data.frames.len(), 31);
    let p = viewer.preview.as_ref().unwrap();
    let initial = (p.nav.current, p.log.clone(), viewer.chart_id);
    let hover = |index| {
        Action::Timeline(Hover(
            revision,
            Some(Target::Frame {
                index,
                channel: None,
            }),
        ))
    };
    for i in 1..=3 {
        viewer.inspector(hover(i));
    }
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Thumbnail { index: 1, .. }
    ));
    assert!(
        viewer
            .preview
            .as_ref()
            .unwrap()
            .timeline
            .thumbnail()
            .is_none()
    );
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Thumbnail { index: 3, .. }
    ));
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(p.timeline.thumbnail().unwrap().index, 3);
    assert_eq!((p.nav.current, p.log.clone(), viewer.chart_id), initial);
    viewer.inspector(Action::Timeline(Hover(
        revision,
        Some(Target::Frame {
            index: 3,
            channel: Some(0),
        }),
    )));
    viewer.inspector(hover(5));
    viewer.inspector(Action::Timeline(Frames(false)));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Thumbnail { index: 5, .. }
    ));
    assert!(
        viewer
            .preview
            .as_ref()
            .unwrap()
            .timeline
            .thumbnail()
            .is_none()
    );
    viewer.inspector(Action::Timeline(Hover(
        revision,
        Some(Target::Density { count: 42 }),
    )));
    viewer.inspector(Action::Timeline(Pick(revision, 3)));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 3));
}

#[tokio::test]
async fn zoom_discards_in_flight_thumbnails_and_old_pointer_events() {
    use timeline::{Control::*, Target};
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let _ = viewer.update(Message::FirstFrame);
    let Event::Timeline { revision, .. } = reply(&mut viewer, &mut stream).await else {
        panic!()
    };
    let mark = Some(Target::Frame {
        index: 1,
        channel: None,
    });
    viewer.inspector(Action::Timeline(Hover(revision, mark)));
    viewer.inspector(Action::Timeline(Zoom(0.5, 0.25)));
    let _ = viewer.update(Message::FirstFrame);
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Thumbnail { index: 1, .. }
    ));
    let p = viewer.preview.as_ref().unwrap();
    assert!(p.timeline.thumbnail().is_none());
    let Event::Timeline { revision: new, .. } = reply(&mut viewer, &mut stream).await else {
        panic!()
    };
    assert_ne!(revision, new);
    viewer.inspector(Action::Timeline(Hover(revision, mark)));
    viewer.inspector(Action::Timeline(Pick(revision, 1)));
    viewer.inspector(Action::Timeline(Pick(new, 2)));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 2));
}

fn flush_edits(viewer: &mut Viewer) {
    viewer.inspector(Action::PreviewDue(
        iced::time::Instant::now() + std::time::Duration::from_secs(1),
    ));
}

#[tokio::test]
async fn edits_preview_only_the_latest_draft_across_navigation_and_reset() {
    use numass_processing::process::Algorithm;
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let p = viewer.preview.as_ref().unwrap();
    let applied = p.applied.clone();
    let counts = (p.events, p.nav.matches.clone(), p.nav.empty.clone());
    let edit = |threshold| {
        Message::Parameters(parameters::Message::Algorithm(Algorithm::FirstPeak {
            threshold,
            left: 2,
        }))
    };
    let _ = viewer.update(edit(11));
    let _ = viewer.update(edit(12));
    assert!(
        viewer.chart.is_none(),
        "never leave the previous waveform under a new draft"
    );
    assert!(viewer.preview.as_ref().unwrap().phase == Phase::Idle);
    flush_edits(&mut viewer);
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Preview { result: Ok(_), .. }
    ));
    let p = viewer.preview.as_ref().unwrap();
    assert!(p.log.contains("threshold: 12"), "{}", p.log);
    assert_eq!(p.applied, applied);
    assert_eq!(
        (p.events, &p.nav.matches, &p.nav.empty),
        (counts.0, &counts.1, &counts.2)
    );
    assert!(p.spectrum.is_some());
    viewer.seek(1);
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Preview { result: Ok(f), .. } if f.frame.index == 1)
    );
    assert!(
        viewer
            .preview
            .as_ref()
            .unwrap()
            .log
            .contains("threshold: 12")
    );
    let _ = viewer.update(Message::Reset);
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 1));
    assert!(
        !viewer
            .preview
            .as_ref()
            .unwrap()
            .log
            .contains("threshold: 12")
    );
}

#[tokio::test]
async fn changed_script_runs_only_on_explicit_request_and_only_on_this_frame() {
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let _ = viewer.update(Message::Parameters(parameters::Message::AddStep(
        PreprocessStep::Script {
            source: "return function(frame, trace) host.log(trace, {message = 'one frame'}) end"
                .into(),
        },
    )));
    flush_edits(&mut viewer);
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Preview { result: Ok(f), .. } if f.frame.details.is_none())
    );
    let p = viewer.preview.as_ref().unwrap();
    assert!(
        p.trial
            .requires_apply
            .as_ref()
            .unwrap()
            .contains("Run on frame")
    );
    assert!(p.log.is_empty() && viewer.chart.is_some());
    viewer.inspector(Action::RunOnFrame);
    assert!(
        !viewer.preview.as_ref().unwrap().can_apply(),
        "isolated request in flight"
    );
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Preview { result: Ok(f), .. } if f.frame.details.is_some())
    );
    assert!(viewer.preview.as_ref().unwrap().log.contains("one frame"));
    viewer.inspector(Action::ToggleLog);
    viewer.seek(1);
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Preview { result: Ok(f), .. } if f.frame.index == 1 && f.frame.details.is_none())
    );
    assert!(viewer.preview.as_ref().unwrap().log.is_empty());
    let _ = viewer.update(Message::Inspector(Action::Apply));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Selected(_)
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
    viewer.seek(2);
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
    assert_eq!(
        viewer
            .preview
            .as_ref()
            .unwrap()
            .log
            .matches("one frame")
            .count(),
        1
    );
}

#[tokio::test]
async fn edits_while_opening_are_previewed_after_the_first_applied_frame() {
    let mut viewer = selected_point().await;
    let batch = viewer.update(Message::Apply);
    deliver(&mut viewer, batch).await;
    let mut stream = into_stream(viewer.update(Message::Sample)).unwrap();
    let kev = !viewer.run.applied.process.convert_to_kev;
    let _ = viewer.update(Message::Parameters(parameters::Message::Kev(kev)));
    flush_edits(&mut viewer);
    ready(&mut viewer, &mut stream).await;
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Selected(_)
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(p.applied.as_ref(), Some(&viewer.run.applied));
    assert!(matches!(p.phase, Phase::Preview(_)));
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Preview { result: Ok(f), .. }
        if f.frame.details.as_ref().is_some_and(|d| d.kev == kev))
    );
}

#[tokio::test]
async fn edits_during_first_selection_do_not_replace_the_applied_snapshot() {
    let mut viewer = selected_point().await;
    let batch = viewer.update(Message::Apply);
    deliver(&mut viewer, batch).await;
    let mut stream = into_stream(viewer.update(Message::Sample)).unwrap();
    ready(&mut viewer, &mut stream).await;
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    let applied = viewer.run.applied.clone();
    let _ = viewer.update(Message::Parameters(parameters::Message::Kev(
        !applied.process.convert_to_kev,
    )));
    flush_edits(&mut viewer);
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Selected(_)
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Preview { result: Ok(_), .. }
    ));
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(p.applied.as_ref(), Some(&applied));
    assert_ne!(
        p.frame.as_ref().unwrap().details.as_ref().unwrap().kev,
        p.band_kev
    );
}

#[tokio::test]
async fn experimental_failure_is_local_and_superseded_errors_are_discarded() {
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let _ = viewer.update(Message::Parameters(parameters::Message::AddStep(
        PreprocessStep::Script {
            source: "return function(frame) error('frame failure') end".into(),
        },
    )));
    viewer.inspector(Action::RunOnFrame);
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Preview { result: Err(_), .. }
    ));
    let p = viewer.preview.as_ref().unwrap();
    assert!(p.status.contains("frame failure"));
    assert!(p.error.is_none() && p.spectrum.is_some() && p.navigable());
    assert!(p.log.is_empty() && viewer.chart.is_none());
    viewer.inspector(Action::RunOnFrame);
    viewer.seek(1);
    viewer.seek(2);
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Preview { result: Err(_), .. }
    ));
    assert!(
        !viewer
            .preview
            .as_ref()
            .unwrap()
            .status
            .contains("frame failure")
    );
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Preview { result: Ok(f), .. } if f.frame.index == 2 && f.frame.details.is_none())
    );
    assert!(viewer.chart.is_some());
}

#[tokio::test]
async fn point_apply_snapshots_the_draft_and_reset_targets_the_current_screen() {
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let batch = viewer.run.applied.clone();
    let result = viewer.run.files[&0].result.clone().unwrap();
    let _ = viewer.update(Message::Parameters(parameters::Message::Bins("113".into())));
    let draft = viewer.parameters.settings().unwrap();
    assert_ne!(*batch, draft);
    let _ = viewer.update(Message::Inspector(Action::Apply));
    assert!(
        viewer.chart.is_none(),
        "must hide stale waveforms during Apply"
    );
    assert!(viewer.preview.as_ref().unwrap().spectrum.is_none());
    let _ = viewer.update(Message::Parameters(parameters::Message::Bins("129".into())));
    let _ = viewer.update(Message::Inspector(Action::Apply));
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Processed(Ok(p)) if p.histogram.x.len() == 113)
    );
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Selected(_)
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
    assert_eq!(viewer.parameters.settings().unwrap().histogram.bins, 129);
    let _ = viewer.update(Message::Reset);
    assert_eq!(viewer.parameters.settings().unwrap(), draft);
    let _ = viewer.update(Message::Back);
    assert_eq!(viewer.parameters.settings().unwrap(), draft);
    assert!(std::sync::Arc::ptr_eq(
        &result,
        viewer.run.files[&0].result.as_ref().unwrap()
    ));
    let _ = viewer.update(Message::Reset);
    assert_eq!(viewer.parameters.settings().unwrap(), *batch);
    assert!(viewer.chart.is_some());
}

#[tokio::test]
async fn empty_frames_follow_applied_processing_not_the_spectrum_band() {
    use numass_processing::postprocess::PostProcessStep;

    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let band = Some(1e20..2e20);
    viewer.change_band(band.clone());
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events == 0));
    let _ = viewer.update(Message::Parameters(parameters::Message::Append(
        PostProcessStep::SuppressBelowAmplitude { threshold: 1e10 },
    )));
    let _ = viewer.update(Message::Inspector(Action::Apply));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events == 0));
    viewer.inspector(Action::Mode(FrameMode::Empty));
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(p.nav.slider_len(), 31);
    assert_eq!(p.band, band);
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 0));
    viewer.inspector(Action::Step {
        forward: true,
        physical: false,
    });
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 1));
    viewer.inspector(Action::Clear);
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events == 0));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 1));
    let chart_id = viewer.chart_id;
    viewer.inspector(Action::Mode(FrameMode::All));
    assert_eq!(viewer.chart_id, chart_id);
    viewer.inspector(Action::Mode(FrameMode::Matches));
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(p.nav.current, None);
    assert_eq!(p.status, "No matching frames");
}

#[tokio::test]
async fn applying_preserves_a_physical_frame_outside_the_band_and_clears_incompatible_units() {
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    viewer.change_band(Some(1e20..2e20));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events == 0));
    viewer.inspector(Action::Mode(FrameMode::All));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
    viewer.seek(9);
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 9));
    let _ = viewer.update(Message::Inspector(Action::Apply));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events == 0));
    assert_eq!(viewer.preview.as_ref().unwrap().nav.current, Some(9));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 9));
    let kev = viewer.run.applied.process.convert_to_kev;
    let _ = viewer.update(Message::Parameters(parameters::Message::Kev(!kev)));
    let _ = viewer.update(Message::Inspector(Action::Apply));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events > 0));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 9));
    let p = viewer.preview.as_ref().unwrap();
    assert!(p.band.is_none() && p.min.is_empty() && p.max.is_empty());
    assert_eq!(p.nav.mode, FrameMode::All);
    assert!(p.notice.contains("units changed"));
}

#[tokio::test]
async fn changed_timestamps_reopen_and_locate_the_original_frame() {
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    viewer.seek(7);
    let Event::Frame(frame) = reply(&mut viewer, &mut stream).await else {
        panic!()
    };
    let generation = viewer.preview.as_ref().unwrap().generation;
    let repair = viewer.run.applied.preprocess.timestamps.repair;
    let _ = viewer.update(Message::Parameters(parameters::Message::Repair(!repair)));
    let task = viewer.update(Message::Inspector(Action::Apply));
    assert_ne!(viewer.preview.as_ref().unwrap().generation, generation);
    viewer.inspection_event(generation, Event::Failed("stale".into()));
    assert!(viewer.preview.as_ref().unwrap().error.is_none());
    let mut reopened = into_stream(task).unwrap();
    ready(&mut viewer, &mut reopened).await;
    assert!(matches!(
        reply(&mut viewer, &mut reopened).await,
        Event::Located(Some(_))
    ));
    assert!(matches!(
        reply(&mut viewer, &mut reopened).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(
        reply(&mut viewer, &mut reopened).await,
        Event::Selected(_)
    ));
    assert!(
        matches!(reply(&mut viewer, &mut reopened).await, Event::Frame(f) if f.origin == frame.origin)
    );
    assert_eq!(
        viewer
            .preview
            .as_ref()
            .unwrap()
            .applied
            .as_ref()
            .unwrap()
            .preprocess
            .timestamps
            .repair,
        !repair
    );
}

#[tokio::test]
async fn retry_after_worker_loss_keeps_the_last_visible_frame() {
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    viewer.seek(8);
    let Event::Frame(frame) = reply(&mut viewer, &mut stream).await else {
        panic!()
    };
    let generation = viewer.preview.as_ref().unwrap().generation;
    viewer.inspection_event(generation, Event::Failed("lost worker".into()));
    assert!(viewer.chart.is_none());
    let mut reopened = into_stream(viewer.update(Message::Inspector(Action::Apply))).unwrap();
    ready(&mut viewer, &mut reopened).await;
    assert!(matches!(
        reply(&mut viewer, &mut reopened).await,
        Event::Located(Some(8))
    ));
    assert!(matches!(
        reply(&mut viewer, &mut reopened).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(
        reply(&mut viewer, &mut reopened).await,
        Event::Selected(_)
    ));
    assert!(
        matches!(reply(&mut viewer, &mut reopened).await, Event::Frame(f) if f.origin == frame.origin)
    );
}

#[tokio::test]
async fn failed_apply_keeps_the_last_successful_snapshot_for_retry() {
    let mut viewer = selected_point().await;
    let mut stream = open_batch_point(&mut viewer).await;
    let batch = viewer.run.applied.clone();
    let _ = viewer.update(Message::Parameters(parameters::Message::Bins("0".into())));
    let _ = viewer.update(Message::Inspector(Action::Apply));
    let p = viewer.preview.as_ref().unwrap();
    assert!(p.error.is_some() && !p.navigable() && p.spectrum.is_none());
    assert!(viewer.chart.is_none() && p.log.is_empty());
    let _ = viewer.update(Message::Reset);
    let _ = viewer.update(Message::Parameters(parameters::Message::AddStep(
        PreprocessStep::Script {
            source: "return function(frame) error('failed point') end".into(),
        },
    )));
    let _ = viewer.update(Message::Inspector(Action::Apply));
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Processed(Err(e)) if e.contains("failed point"))
    );
    let p = viewer.preview.as_ref().unwrap();
    assert!(p.spectrum.is_none() && !p.navigable() && p.can_apply());
    assert_eq!(p.applied.as_ref(), Some(&batch));
    let _ = viewer.update(Message::Reset);
    assert_eq!(viewer.parameters.settings().unwrap(), *batch);
    let _ = viewer.update(Message::Inspector(Action::Apply));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Selected(_)
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
    assert!(viewer.chart.is_some());
    assert!(viewer.preview.as_ref().unwrap().navigable());
}

#[tokio::test]
async fn display_changes_keep_the_current_log_and_never_request_a_new_trace() {
    let mut viewer = selected_point().await;
    let node = viewer.catalog.selected_files()[0].0;
    let mut stream =
        into_stream(viewer.update(Message::Catalog(0, catalog::Message::Inspect(node)))).unwrap();
    ready(&mut viewer, &mut stream).await;
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Selected(_)
    ));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 0));
    let log = viewer.preview.as_ref().unwrap().log.clone();
    assert!(log.contains("extracted events"));
    viewer.inspector(Action::ToggleLog);
    for layer in [Layer::Pre, Layer::Process, Layer::Post] {
        viewer.inspector(Action::ToggleLayer(layer));
    }
    assert!(viewer.chart.is_none(), "raw must be opt-in");
    assert_eq!(viewer.preview.as_ref().unwrap().log, log);
    viewer.inspector(Action::ToggleLayer(Layer::Raw));
    assert!(viewer.chart.is_some());
    let channels = viewer.preview.as_ref().unwrap().channels.clone();
    assert!(!channels.is_empty());
    for &channel in &channels {
        viewer.inspector(Action::ToggleChannel(channel));
    }
    assert!(viewer.chart.is_none());
    assert_eq!(viewer.preview.as_ref().unwrap().log, log);
    viewer.seek(1);
    assert!(viewer.preview.as_ref().unwrap().log.is_empty());
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 1));
    assert_eq!(viewer.waveform.hidden, channels);
    viewer.seek(0);
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 0));
    assert!(viewer.chart.is_none());
    assert_eq!(viewer.preview.as_ref().unwrap().log, log);
    viewer.inspector(Action::ToggleChannel(*channels.first().unwrap()));
    assert!(viewer.chart.is_some());
    let _ = viewer.update(Message::Back);
    assert!(viewer.waveform.log_open);
    assert!(viewer.waveform.raw);
    assert!(!viewer.waveform.pre);
}

#[test]
fn hiding_a_channel_keeps_unscoped_diagnostics_without_any_signal() {
    use numass_processing::debug_trace::{DebugTrace, TraceHLine, TraceMarkers, TraceVLine};
    use numass_viewer_core::inspection::FrameDetails;

    let mut diagnostics = DebugTrace::default();
    diagnostics.hline(TraceHLine::new(12.).channel(4));
    diagnostics.vline(TraceVLine::new(50.).channel(4));
    diagnostics.markers(TraceMarkers::new(vec![[50., 12.]]).channel(4));
    let mut frame = FrameView {
        origin: 0,
        index: 0,
        count: 1,
        time_ns: 0,
        trace: DebugTrace::default(),
        details: Some(FrameDetails {
            processed: vec![],
            diagnostics,
            final_events: vec![TraceMarkers::new(vec![[50., 1.5]]).channel(4)],
            links: vec![],
            kev: true,
        }),
    };
    let mut options = WaveformOptions::default();
    assert!(options.chart(&frame, None).is_ok());
    options.hidden.insert(4);
    assert!(options.chart(&frame, Some(1.0..2.0)).is_err());
    frame
        .details
        .as_mut()
        .unwrap()
        .diagnostics
        .vline(TraceVLine::new(5.).named("RESET"));
    assert!(options.chart(&frame, None).is_ok());
    options.toggle(Layer::Process);
    assert!(options.chart(&frame, None).is_err());
}

#[tokio::test]
async fn inspecting_a_result_processes_once_before_selecting_frames() {
    let mut viewer = selected_point().await;
    let batch = viewer.update(Message::Apply);
    deliver(&mut viewer, batch).await;
    let _ = viewer.update(Message::Parameters(parameters::Message::AddStep(
        PreprocessStep::Script {
            source: "return function(frame) error('unapplied draft') end".into(),
        },
    )));
    let mut stream = into_stream(viewer.update(Message::Sample)).unwrap();
    assert!(
        viewer
            .parameters
            .differs_from(&viewer.preview.as_ref().unwrap().settings)
    );
    ready(&mut viewer, &mut stream).await;
    let Event::Processed(Ok(processed)) = reply(&mut viewer, &mut stream).await else {
        panic!("expected the applied pipeline, not the Luau draft");
    };
    assert_eq!(
        processed.histogram.channels,
        viewer.run.files[&0]
            .result
            .as_ref()
            .unwrap()
            .histogram
            .channels
    );
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Selected(_)
    ));
    let _ = viewer.update(Message::Back);
}

#[tokio::test]
async fn empty_band_keeps_spectrum_and_only_latest_selection_requests_a_frame() {
    let mut viewer = selected_point().await;
    let batch = viewer.update(Message::Apply);
    deliver(&mut viewer, batch).await;
    let band = Some(1e20..2e20);
    let _ = viewer.update(Message::HistogramBand(viewer.chart_id, band.clone()));
    let mut stream = into_stream(viewer.update(Message::Sample)).unwrap();
    ready(&mut viewer, &mut stream).await;
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Processed(Ok(_))
    ));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events == 0));
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(p.nav.current, None);
    assert_eq!(p.spectrum.as_ref().unwrap().band(), band);
    assert!(viewer.chart.is_none());
    viewer.inspector(Action::Mode(FrameMode::All));
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 0));
    assert!(viewer.chart.is_some());
    viewer.inspector(Action::EditMin("NaN".into()));
    viewer.inspector(Action::Set);
    assert_eq!(viewer.preview.as_ref().unwrap().band, band);

    viewer.inspector(Action::Clear);
    for max in ["3e20", "4e20"] {
        viewer.inspector(Action::EditMin("1e20".into()));
        viewer.inspector(Action::EditMax(max.into()));
        viewer.inspector(Action::Set);
    }
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events > 0));
    assert!(
        viewer.preview.as_ref().unwrap().nav.matches.is_empty(),
        "obsolete selection published"
    );
    assert!(viewer.chart.is_none());
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Selected(s) if s.events == 0));
    let p = viewer.preview.as_ref().unwrap();
    assert_eq!(p.band, Some(1e20..4e20));
    assert_eq!(p.nav.current, None);
    viewer.inspector(Action::Clear);
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Selected(_)
    ));
    assert!(matches!(
        reply(&mut viewer, &mut stream).await,
        Event::Frame(_)
    ));
    assert_eq!(
        viewer.preview.as_ref().unwrap().nav.target_position(),
        Some(0)
    );
    let _ = viewer.update(Message::Back);
    assert_eq!(viewer.chart.as_ref().unwrap().band(), band);
}

#[tokio::test]
async fn draft_script_needs_confirmation_and_failure_still_allows_raw_navigation() {
    let mut viewer = selected_point().await;
    let _ = viewer.update(Message::Parameters(parameters::Message::AddStep(
        PreprocessStep::Script {
            source: "return function(frame) error('intentional failure') end".into(),
        },
    )));
    let node = viewer.catalog.selected_files()[0].0;
    let mut stream =
        into_stream(viewer.update(Message::Catalog(0, catalog::Message::Inspect(node)))).unwrap();
    ready(&mut viewer, &mut stream).await;
    assert!(viewer.preview.as_ref().unwrap().phase == Phase::ConfirmScript);
    viewer.inspector(Action::Process);
    assert!(
        matches!(reply(&mut viewer, &mut stream).await, Event::Processed(Err(e)) if e.contains("intentional failure"))
    );
    viewer.inspector(Action::Raw);
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 0));
    viewer.inspector(Action::Step {
        forward: true,
        physical: false,
    });
    assert!(matches!(reply(&mut viewer, &mut stream).await, Event::Frame(f) if f.index == 1));
    assert!(viewer.chart.is_some());
    let _ = viewer.update(Message::Back);
    assert!(stream.next().await.is_none());
}
#[tokio::test]
async fn explicit_band_belongs_to_the_histogram_of_one_run() {
    let mut viewer = selected_point().await;
    let task = viewer.update(Message::Apply);
    deliver(&mut viewer, task).await;
    let band = Some(1.25..8.5);
    let _ = viewer.update(Message::HistogramBand(viewer.chart_id, band.clone()));
    for mode in [Mode::Ppt, Mode::Ppv] {
        let _ = viewer.update(Message::Mode(mode));
        let _open = viewer.update(Message::Sample);
        assert_eq!(viewer.preview.as_ref().unwrap().band, None);
        let _ = viewer.update(Message::Back);
    }
    let _ = viewer.update(Message::Mode(Mode::Histogram));
    assert_eq!(viewer.chart.as_ref().unwrap().band(), band);
    let node = viewer.run.files[&0].node;
    let _open = viewer.update(Message::Catalog(0, catalog::Message::Inspect(node)));
    assert_eq!(viewer.preview.as_ref().unwrap().band, None);
    let _ = viewer.update(Message::Back);
    let _open = viewer.update(Message::Sample);
    assert_eq!(viewer.preview.as_ref().unwrap().band, band);
    let _ = viewer.update(Message::Back);
    let task = viewer.update(Message::Apply);
    deliver(&mut viewer, task).await;
    assert_eq!(viewer.chart.as_ref().unwrap().band(), None);
}
