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
    assert!(viewer.preview.as_ref().unwrap().draft_differs);
    ready(&mut viewer, &mut stream).await;
    let Event::Processed(Ok(histogram)) = reply(&mut viewer, &mut stream).await else {
        panic!("expected the applied pipeline, not the Luau draft");
    };
    assert_eq!(
        histogram.channels,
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
    viewer.inspector(Action::All(true));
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
        viewer.preview.as_ref().unwrap().nav.match_position(),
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
