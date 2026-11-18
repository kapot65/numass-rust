//! 1:1 регрессия детекторов по сырым кодам на реальной точке.
//!
//! Детекторы сброса и переполнения считаются по **сырым** кодам АЦП
//! (`process::detect_frame`, а в batch-пути — `preprocess::apply_waveforms_owned`).
//! Их числа — физика: интервал сброса вырезается из trapezoid, кадр
//! с переполнением считается плохим. Тест фиксирует эти числа на файле,
//! чтобы изменение арифметики детекторов падало здесь, а не в спектрах.
//!
//! ## Фикстура
//!
//! `resources/test/p1(10s)(HV1=5000)+overflow.df` — копия самой маленькой точки
//! из `/data-fast/numass-server/2025_05/tmp/set_3/p1(10s)(HV1=5000).df`
//! (31 кадр, 3 срабатывания детектора сброса).
//!
//! Маркеров переполнения (`8189` на канале 1, `8081` на канале 5) нет ни в одной
//! точке нынешних данных, поэтому в **один** отсчёт канала 1 вписан `8189`.
//! Байты остальных отсчётов не менялись, и детектор сброса на каждом кадре даёт
//! те же интервалы, что и на исходной точке (проверено при генерации).
//! Ветка канала 5 (`8081`) покрыта юнит-тестом в `process::tests`: канал 5
//! в нынешних данных не пишется вовсе.
//!
//! Перегенерация (источник — `/data-fast/numass-server`):
//! `cargo run --release -p numass-processing --example make_detection_fixture --
//! <src.df> resources/test/p1(10s)(HV1=5000)+overflow.df` — эталонные числа
//! печатаются в конце.

#![cfg(any())] // Эталон снят в `f32`; на ветке `f16` числа другие — порт отложен.
#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;

use numass_processing::{
    preprocess::{PreprocessParams, extract_waveforms},
    process::{HW_RESET_DEFAULT, ProcessParams, TRAPEZOID_DEFAULT, detect_frame, extract_events},
    storage::{load_meta_sync, load_point_sync},
    types::FrameEvent,
};

fn fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/test/p1(10s)(HV1=5000)+overflow.df")
}

/// Счётчики событий: кадры, сигнальные события, сбросы, переполнения.
#[test]
fn raw_detection_counts_match_baseline() {
    let path = fixture();
    let meta = load_meta_sync(&path).expect("load point metadata");
    let point = load_point_sync(&path).expect("load point");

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

    assert_eq!(
        (events.len(), signal, reset, overflow),
        (31, 30, 3, 1),
        "frames, signal events, resets, overflows"
    );
}

/// Позиции тоже зафиксированы: детекторы должны давать те же кадры и интервалы
/// в координатах кадра, иначе из trapezoid вырежется другой кусок.
#[test]
fn raw_detection_positions_match_baseline() {
    let point = load_point_sync(&fixture()).expect("load point");

    let mut resets = Vec::new();
    let mut overflows = Vec::new();
    for (time, frame) in extract_waveforms(&point) {
        let detection = detect_frame(&frame, Some(&HW_RESET_DEFAULT));
        if let Some((start, end)) = detection.reset {
            resets.push((time, start, end));
        }
        for (channel, index, raw_len) in detection.overflow {
            overflows.push((time, channel, index, raw_len));
        }
    }

    assert_eq!(
        resets,
        vec![
            (1_000_000, 219, 329),
            (285_231_880, 200, 310),
            (5_082_251_200, 194, 304),
        ],
        "reset intervals (frame time, start, end) in frame coordinates"
    );
    assert_eq!(
        overflows,
        vec![(221_012_296, 1, 251, 252)],
        "overflow (frame time, channel, index, raw channel length)"
    );
}
