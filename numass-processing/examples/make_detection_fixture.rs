//! Готовит фикстуру для `tests/raw_detection_baseline.rs`.
//!
//! Берёт реальную точку, вписывает маркер переполнения `8189` в один отсчёт
//! канала 1 (в нынешних данных маркеров нет) и пишет копию в ресурсы.
//! Байты остальных отсчётов не меняются, детектор сброса даёт те же интервалы.
//!
//! ```text
//! cargo run --release -p numass-processing --example make_detection_fixture -- \
//!     <src.df> <dst.df>
//! ```

use numass_processing::{
    numass::protos::rsb_event,
    preprocess::{PreprocessParams, extract_waveforms},
    process::{HW_RESET_DEFAULT, ProcessParams, TRAPEZOID_DEFAULT, detect_frame, extract_events},
    storage::{load_meta_json_sync, load_meta_sync, load_point_sync},
    types::FrameEvent,
};
use protobuf::Message;

/// Маркер переполнения канала 1 в сырых кодах АЦП.
const CH1_MARKER: i16 = 8189;

/// Те же байты кадра, но последний отсчёт заменён маркером.
///
/// Именно последний: спад *в* маркер сбросом не считается (`8189 - x < treshold`),
/// поэтому детектор сброса на этом кадре не меняется.
fn with_marker(frame: &rsb_event::point::channel::block::Frame) -> Option<Vec<u8>> {
    let mut data = frame.data.clone();
    let samples = data.as_chunks::<2>().0.len();
    if samples == 0 {
        return None;
    }
    let last = (samples - 1) * 2;
    data[last..last + 2].copy_from_slice(&CH1_MARKER.to_ne_bytes());
    Some(data)
}

/// Интервалы сброса по кадрам точки: время кадра и интервал в его координатах.
fn resets(point: &rsb_event::Point) -> Vec<(u64, (usize, usize))> {
    extract_waveforms(point)
        .iter()
        .filter_map(|(time, frame)| {
            detect_frame(frame, Some(&HW_RESET_DEFAULT))
                .reset
                .map(|reset| (*time, reset))
        })
        .collect()
}

fn main() {
    let src = std::env::args().nth(1).expect("source point");
    let dst = std::env::args().nth(2).expect("destination point");

    let meta_json = load_meta_json_sync(std::path::Path::new(&src)).expect("metadata json");
    let mut point = load_point_sync(std::path::Path::new(&src)).expect("load point");
    let resets_before = resets(&point);

    let mut patched = false;
    'outer: for channel in &mut point.channels {
        if channel.id != 1 {
            continue;
        }
        for block in &mut channel.blocks {
            for frame in &mut block.frames {
                if let Some(data) = with_marker(frame) {
                    frame.data = data;
                    patched = true;
                    break 'outer;
                }
            }
        }
    }
    assert!(patched, "point has no channel 1 frame to patch");

    let resets_after = resets(&point);
    assert_eq!(
        resets_before, resets_after,
        "reset detection must not change"
    );

    let mut file = std::fs::File::create(&dst).expect("create destination");
    dataforge::write_df_message_sync(&mut file, &meta_json, Some(point.write_to_bytes().unwrap()))
        .expect("write point");
    drop(file);

    // Эталонные числа печатаем уже по записанному файлу — его и читает тест.
    let meta = load_meta_sync(std::path::Path::new(&dst)).expect("load written metadata");
    let point = load_point_sync(std::path::Path::new(&dst)).expect("load written point");
    let (events, _) = extract_events(
        meta,
        point,
        &PreprocessParams::trapezoid(),
        &ProcessParams {
            algorithm: TRAPEZOID_DEFAULT,
            convert_to_kev: false,
        },
    )
    .expect("extract events");

    let (mut signal, mut reset, mut overflow) = (0, 0, 0);
    for records in events.values() {
        for (_, event) in records {
            match event {
                FrameEvent::Event { .. } => signal += 1,
                FrameEvent::Reset { .. } => reset += 1,
                FrameEvent::Overflow { .. } => overflow += 1,
                FrameEvent::Frame { .. } => {}
            }
        }
    }
    println!(
        "{dst}: frames={} signal={signal} reset={reset} overflow={overflow}",
        events.len()
    );
    println!("reset intervals: {resets_after:?}");
}
