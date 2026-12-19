use super::*;
use numass_processing::{
    numass::protos::rsb_event,
    preprocess::{TimestampParams, extract_waveforms},
};

use super::preview::{Preview, Source};
use numass_processing::{
    postprocess::PostProcessStep, preprocess::StaticPointParams, process::Algorithm,
    types::bin_time,
};

fn source(frames: &[(u64, &[i16])]) -> Source {
    use rsb_event::point::{
        Channel,
        channel::{Block, block::Frame},
    };
    let point = rsb_event::Point {
        channels: vec![Channel {
            blocks: vec![Block {
                frames: frames
                    .iter()
                    .map(|&(time, samples)| Frame {
                        time,
                        data: samples.iter().flat_map(|s| s.to_ne_bytes()).collect(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    Source {
        point: Arc::new(point),
        params: StaticPointParams {
            hv: 14000.0,
            start_time: Default::default(),
            acquisition_time: nanoseconds(1e9),
            frame_len: bin_time(frames[0].1.len()),
            bad_blocks: Default::default(),
        },
        timestamps: TimestampParams::empty(),
    }
}

#[tokio::test]
async fn navigation_and_repaint_do_not_start_diagnostic_replay() {
    let mut viewer = viewer_for_navigation(vec![10, 20], vec![10, 20]).await;
    viewer
        .preview
        .as_mut()
        .unwrap()
        .preprocess
        .steps
        .push(PreprocessStep::Script {
            source: "return function(frame, trace) host.log(trace, {message = 'replayed'}) end"
                .into(),
        });
    for time in [10, 10, 20, 10] {
        let PlotOf::Ready(trace) = viewer.plot_of(time) else {
            panic!("navigation must work without running a script")
        };
        assert!(trace.stdout.is_none());
        assert!(viewer.open.is_none());
    }
}

#[tokio::test]
async fn reapply_matches_batch_with_metadata_and_ignores_later_edits() {
    use numass_processing::{
        numass::{NumassMeta, Reply, ReplyStatus},
        postprocess::post_process,
        process::extract_events,
        types::FrameEvent,
    };
    let _guard = crate::worker::SCRIPT_TEST_LOCK.lock().await;
    let start_time = chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc();
    let meta = Some(NumassMeta::Reply(Reply::AcquirePoint {
        acquisition_time: 2.0,
        start_time,
        end_time: start_time,
        external_meta: None,
        config: None,
        zero_suppression: None,
        status: ReplyStatus::Ok,
    }));
    let mut viewer = viewer_for_navigation(vec![10, 20], vec![20]).await;
    let source = &mut viewer.preview.as_mut().unwrap().source;
    source.params = StaticPointParams::from_prepared_point(meta.clone(), &source.point).unwrap();
    viewer.preprocess_params.steps.push(PreprocessStep::Script {
        source: r#"
        return function(frame, trace)
            frame[0].samples[1] += static_params.acquisition_time
            if trace then
                host.log(trace, { message = 'diagnostic only' })
                frame[0].samples[1] = 999
            end
        end"#
            .into(),
    });
    viewer.range = 3.0..4.0;
    let input = extract_events(
        meta,
        (*source.point).clone(),
        &viewer.preprocess_params,
        &viewer.process,
    )
    .unwrap();
    let (events, _) = post_process(input, &viewer.postprocess).unwrap();
    let FrameEvent::Event { amplitude, .. } = &events[&20][0].1 else {
        panic!("expected batch event")
    };
    assert_eq!(*amplitude, 3.0);

    viewer.reapply_triggers(egui::Context::default());
    assert!(viewer.preview.is_none());
    viewer.preprocess_params.steps.clear();
    viewer.range = 0.0..1.0;
    viewer.reapply_triggers(egui::Context::default());
    let applied = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(result) = viewer.pending.as_ref().unwrap().lock().take() {
                break result;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reapply did not finish");
    viewer.install(applied);
    viewer.show_all_frames = false;
    assert_eq!(viewer.displayed_frames(), [20]);
    viewer.request_trace(egui::Context::default());
    let (time, reply) = viewer.open.as_ref().unwrap();
    assert_eq!(*time, 20);
    let reply = Arc::clone(reply);
    viewer.request_trace(egui::Context::default());
    viewer.reapply_triggers(egui::Context::default());
    assert!(viewer.pending.is_none());
    assert!(Arc::ptr_eq(&reply, &viewer.open.as_ref().unwrap().1));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while viewer.tracing() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("trace did not finish");
    let PlotOf::Ready(trace) = viewer.plot_of(20) else {
        panic!("applied frame should be ready")
    };
    assert_eq!(trace.stdout.as_ref().unwrap()[0].message, "diagnostic only");
    assert!(matches!(viewer.plot_of(20), PlotOf::Ready(cached) if Arc::ptr_eq(&trace, &cached)));
    assert!(matches!(viewer.plot_of(10), PlotOf::Ready(other) if other.stdout.is_none()));
    assert_eq!(
        trace.curves.as_ref().unwrap().last().unwrap().points[0][1],
        f64::from(*amplitude)
    );
    assert_eq!(
        trace.markers.as_ref().unwrap().last().unwrap().points[0][1],
        f64::from(*amplitude)
    );
}

#[tokio::test]
async fn plot_uses_the_applied_point_baseline() {
    use numass_processing::preprocess::Baseline;
    let source = source(&[
        (100, &[10, 10, 10]),
        (200, &[10, 10, 10]),
        (300, &[20, 20, 21]),
    ]);
    let mut preprocess = PreprocessParams::empty();
    preprocess.steps = vec![PreprocessStep::Baseline(Baseline::Point {
        min: 2.0,
        max: 120.0,
        step: 0.5,
    })];
    let process = ProcessParams {
        algorithm: Algorithm::Max {},
        convert_to_kev: false,
    };
    let preview = Preview::build(
        source,
        preprocess,
        process,
        PostProcessParams::empty(),
        10.0..11.0,
    )
    .await
    .unwrap();
    assert_eq!(preview.triggers, [300]);
    let mut trace = DebugTrace::default();
    let raw = frame_at(&preview.source.point, 300).unwrap();
    preview.trace_frame(300, &raw, &mut trace).unwrap();
    let curves = trace.curves.unwrap();
    let plotted = curves
        .iter()
        .find(|c| c.name.as_deref() == Some("pre ch #1"))
        .unwrap();
    assert_eq!(plotted.points[0][1], 9.75);
}

#[tokio::test]
async fn merge_is_shown_only_on_its_hardware_frame() {
    use numass_processing::{debug_trace::TraceStyle, postprocess::MergeChannelRule};
    let bad_time = numass_processing::preprocess::CUTOFF_BIN_SIZE;
    let mut source = source(&[
        (100, &[1, 10]),
        (112, &[20, 1]),
        (200, &[3, 1]),
        (300, &[50, 1]),
        (bad_time, &[30, 1]),
    ]);
    let mut second_channel = self::source(&[(100, &[1, 20])]).point.channels[0].clone();
    second_channel.id = 1;
    Arc::make_mut(&mut source.point)
        .channels
        .push(second_channel);
    source.params.bad_blocks.insert(1);
    let process = ProcessParams {
        algorithm: Algorithm::Max {},
        convert_to_kev: false,
    };
    let post = PostProcessParams {
        steps: vec![
            PostProcessStep::DropBadBlocks {},
            PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::AllChannels,
            },
        ],
    };
    let preview = Preview::build(source, PreprocessParams::empty(), process, post, 30.0..50.0)
        .await
        .unwrap();
    assert_eq!(preview.triggers, [100]);
    assert_eq!(preview.all_frames, [100, 112, 200, 300, bad_time]);
    let raw = extract_waveforms(&preview.source.point);
    for time in [100, 112, 200, bad_time] {
        let mut trace = DebugTrace::default();
        preview.trace_frame(time, &raw[&time], &mut trace).unwrap();
        let links: Vec<_> = trace
            .curves
            .iter()
            .flatten()
            .filter(|c| c.style == Some(TraceStyle::Dotted))
            .collect();
        assert_eq!(links.len(), usize::from(time == 100));
        if time == 100 {
            assert_eq!(links[0].points, [[8.0, 30.0], [8.0, 20.0]]);
            assert_eq!(trace.markers.unwrap().last().unwrap().points, [[8.0, 30.0]]);
        }
    }
}

#[tokio::test]
async fn suppression_uses_calibrated_amplitude() {
    let process = ProcessParams {
        algorithm: Algorithm::Max {},
        convert_to_kev: true,
    };
    let post = PostProcessParams {
        steps: vec![PostProcessStep::SuppressBelowAmplitude { threshold: 10.0 }],
    };
    let preview = Preview::build(
        source(&[(10, &[100, 2]), (20, &[200, 2])]),
        PreprocessParams::empty(),
        process,
        post,
        0.0..200.0,
    )
    .await
    .unwrap();
    assert_eq!(preview.triggers, [20], "100 ADC codes is only ~6.25 keV");
}

/// След открытого кадра пересобирается на каждый кадр отрисовки: строки
/// stdout печатаются один раз на кадр и шаги, а не на каждый repaint.
#[test]
fn trace_console_prints_once_per_frame_and_steps() {
    let console = TraceConsole::default();
    let steps = vec![PreprocessStep::Invert {}];
    let mut trace = DebugTrace::default();
    trace.log("overflow ch 2", Some("120".to_owned()));

    let mut printed = Vec::new();

    console.flush_to(5, &steps, &trace, |line| printed.push(line.to_owned()));
    console.flush_to(5, &steps, &trace, |line| printed.push(line.to_owned()));
    assert_eq!(printed, ["[120] overflow ch 2"]);

    // Смена кадра печатает строки заново: они относятся к другому кадру.
    console.flush_to(6, &steps, &trace, |line| printed.push(line.to_owned()));
    assert_eq!(printed.len(), 2);

    // Смена шагов — тоже новый прогон скрипта.
    console.flush_to(6, &[], &trace, |line| printed.push(line.to_owned()));
    assert_eq!(printed.len(), 3);
}

/// Конструктор вьюера без загрузки файла: только поля, нужные навигации.
async fn viewer_for_navigation(all_frames: Vec<u64>, triggers: Vec<u64>) -> FilteredViewer {
    let frames: Vec<_> = all_frames
        .iter()
        .map(|&t| {
            (
                t,
                if triggers.contains(&t) {
                    &[1i16][..]
                } else {
                    &[0i16][..]
                },
            )
        })
        .collect();
    let process = ProcessParams {
        algorithm: Algorithm::Max {},
        convert_to_kev: false,
    };
    let preview = Preview::build(
        source(&frames),
        PreprocessParams::empty(),
        process.clone(),
        PostProcessParams::empty(),
        1.0..2.0,
    )
    .await
    .unwrap();
    FilteredViewer {
        preprocess_params: PreprocessParams {
            timestamps: TimestampParams::empty(),
            steps: vec![],
        },
        process,
        postprocess: PostProcessParams::default(),
        range: 1.0..2.0,
        filepath: PathBuf::default(),
        preview: Some(preview),
        pending: None,
        legend_hidden: raw_channels_hidden(),
        show_all_frames: true,
        current: 0,
        error: None,
        trace_console: TraceConsole::default(),
        open: None,
        cached_plot: None,
    }
}

/// В режиме «все кадры» слайдер показывает все кадры, а стрелки прыгают
/// только на кадры с событиями (триггеры).
#[tokio::test]
async fn arrows_step_over_all_frames_to_next_trigger() {
    // Триггеры: 20 и 50; все кадры: 10, 20, 30, 40, 50.
    let mut viewer = viewer_for_navigation(vec![10, 20, 30, 40, 50], vec![20, 50]).await;

    // На кадре 10 (без события) вперёд — прыжок на 20, а не на 30.
    viewer.inc();
    assert_eq!(viewer.displayed_frames()[viewer.current], 20);

    // Со следующего триггера 20 вперёд — на 50.
    viewer.inc();
    assert_eq!(viewer.displayed_frames()[viewer.current], 50);

    // Дальше триггеров нет: позиция не меняется.
    viewer.inc();
    assert_eq!(viewer.displayed_frames()[viewer.current], 50);

    // Назад с 50 — на 20.
    viewer.dec();
    assert_eq!(viewer.displayed_frames()[viewer.current], 20);

    // Назад с первого триггера — некуда: остаёмся.
    viewer.dec();
    viewer.dec();
    assert_eq!(viewer.displayed_frames()[viewer.current], 20);
}

/// В обычном режиме (только триггеры) стрелки листают соседние триггеры.
#[tokio::test]
async fn arrows_step_between_triggers_in_trigger_mode() {
    let mut viewer = viewer_for_navigation(vec![10, 20, 30], vec![10, 30]).await;
    viewer.show_all_frames = false;

    viewer.inc();
    assert_eq!(viewer.current, 1);
    viewer.dec();
    assert_eq!(viewer.current, 0);
    viewer.dec();
    assert_eq!(viewer.current, 0);
}
