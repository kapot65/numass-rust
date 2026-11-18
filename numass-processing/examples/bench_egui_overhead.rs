//! Замер стоимости отладочного канала (фича `egui`) при `ui = None`
//! относительно сборки без фичи.
//!
//! Один и тот же пример прогоняется дважды, разница печатных цифр — цена фичи:
//!
//! ```text
//! # Режим 1 — batch: графика вырезана фичей целиком.
//! cargo run --release -p numass-processing --example bench_egui_overhead
//! # Режим 2 — фича собрана, но рисовать нечем (ui = None).
//! cargo run --release -p numass-processing --features egui --example bench_egui_overhead
//! ```
//!
//! Вход — реальная тестовая точка из `resources/test`. Предобработка
//! (материализация + FIR/baseline) и детекторы сброса/переполнения по сырым
//! кодам выполняются до таймера: участков, зависящих от фичи, у них нет. Таймер
//! охватывает `extract_processed` (внутри — `extract_frame` c `&mut None`)
//! и `post_process` (внутри — `post_process_frame`/`merge_splits` c `None`),
//! т.е. ровно режим «фича egui, но ui = None» в сборке с фичей.
//!
//! Известное по чтению кода место, где «фича без рисования» всё равно
//! работает: пакетный прогон не должен собирать геометрию следа.

use std::{hint::black_box, path::Path, time::Instant};

use numass_processing::postprocess::{
    MergeChannelRule, PostProcessParams, PostProcessStep, post_process,
};
use numass_processing::preprocess::{
    OwnedPoint, PreprocessParams, StaticPointParams, apply_waveforms_owned,
};
use numass_processing::process::{
    Algorithm, HW_RESET_DEFAULT, LONGDIFF_DEFAULT, ProcessParams, TRAPEZOID_DEFAULT,
    extract_processed,
};
use numass_processing::storage::{load_meta_sync, load_point_sync};
use numass_processing::types::time_ns;

const WARMUPS: usize = 2;
const REPS: usize = 7;

/// Реп замера — прогон extract/post по всей точке, повторённый это число раз:
/// тестовая точка крошечная (70 кадров по 75 отсчётов), без масштаба
/// разница между сборками не разрешима на фоне шума таймера.
const POINTS_PER_REP: usize = 2000;

fn time_stage<T>(name: &str, frames: usize, mut f: impl FnMut() -> T) {
    for _ in 0..WARMUPS {
        black_box(f());
    }
    let mut samples = Vec::with_capacity(REPS);
    for _ in 0..REPS {
        let t0 = Instant::now();
        let out = f();
        let dt = t0.elapsed();
        samples.push(dt);
        black_box(&out);
    }
    samples.sort();
    let min = samples[0].as_secs_f64() * 1e3;
    let median = samples[samples.len() / 2].as_secs_f64() * 1e3;
    println!(
        "{name:30} min {min:9.2} ms  median {median:9.2} ms  ({:>7.2} µs/frame)",
        min / frames.max(1) as f64 * 1e3,
    );
}

fn main() {
    let point_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/test/p4(30s)(HV1=18300)");

    println!("cfg(feature = \"egui\") = {}", cfg!(feature = "egui"));

    let t0 = Instant::now();
    let point = load_point_sync(&point_path).expect("load_point_sync failed");
    let size_mib = std::fs::metadata(&point_path)
        .map(|meta| meta.len() as f64 / 1024.0 / 1024.0)
        .unwrap_or(0.0);
    println!(
        "load point: {:.2} s ({size_mib:.1} MiB), channels: {}",
        t0.elapsed().as_secs_f64(),
        point.channels.len(),
    );

    let meta = load_meta_sync(&point_path).expect("load_meta_sync failed");
    let static_params = StaticPointParams::from_point(meta, &point).expect("static params");
    drop(point);

    // Предобработка вне таймера: в apply-пути нет участков, зависящих от egui,
    // поэтому входные данные для extract идентичны в обеих сборках. Сырые коды
    // нужны только здесь: дальше работают отсчёты и готовая детекция.
    let prep_avg = PreprocessParams::default();
    let prep_trap = PreprocessParams::trapezoid();
    let t1 = Instant::now();
    let owned_avg = apply_waveforms_owned(
        load_point_sync(&point_path).expect("load_point_sync failed"),
        &prep_avg.steps,
        Some(&static_params),
        Some(&HW_RESET_DEFAULT),
    )
    .expect("preprocess average failed");
    let owned_trap = apply_waveforms_owned(
        load_point_sync(&point_path).expect("load_point_sync failed"),
        &prep_trap.steps,
        Some(&static_params),
        Some(&HW_RESET_DEFAULT),
    )
    .expect("preprocess trapezoid failed");
    println!(
        "preprocess (avg-trap chain, вне таймера): {:.2} s",
        t1.elapsed().as_secs_f64()
    );

    let frames = owned_avg.processed.len();
    println!(
        "frames: {frames}, frame_len = {} ns",
        time_ns(static_params.frame_len)
    );

    let cases: &[(&str, &OwnedPoint, ProcessParams)] = &[
        (
            "Average",
            &owned_avg,
            ProcessParams {
                algorithm: Algorithm::Average {},
                convert_to_kev: true,
            },
        ),
        (
            "Max",
            &owned_avg,
            ProcessParams {
                algorithm: Algorithm::Max {},
                convert_to_kev: true,
            },
        ),
        (
            "LongDiff",
            &owned_avg,
            ProcessParams {
                algorithm: LONGDIFF_DEFAULT,
                convert_to_kev: true,
            },
        ),
        (
            "Trapezoid",
            &owned_trap,
            ProcessParams {
                algorithm: TRAPEZOID_DEFAULT,
                convert_to_kev: true,
            },
        ),
    ];

    for (name, owned, params) in cases {
        // Отдельный прогон вне таймера: контекст (число событий) и лишний прогрев.
        let event_count: usize = extract_processed(&owned.processed, &owned.detection, params)
            .map(|events| events.values().map(Vec::len).sum())
            .expect("extract failed");
        println!("\n[{name}] events per point: {event_count}");

        time_stage(
            &format!("extract        {name}"),
            frames * POINTS_PER_REP,
            || {
                for _ in 0..POINTS_PER_REP {
                    black_box(
                        extract_processed(&owned.processed, &owned.detection, params)
                            .expect("extract stage failed"),
                    );
                }
            },
        );

        if matches!(*name, "Average" | "Trapezoid") {
            let sp = static_params.clone();
            let post_params = PostProcessParams {
                steps: vec![
                    PostProcessStep::DropBadBlocks {},
                    PostProcessStep::LegacySplitMerge {},
                    PostProcessStep::MergeEvents {
                        channel_rule: MergeChannelRule::AllChannels,
                    },
                ],
            };

            time_stage(
                &format!("extract+post   {name}"),
                frames * POINTS_PER_REP,
                || {
                    for _ in 0..POINTS_PER_REP {
                        let events = extract_processed(&owned.processed, &owned.detection, params)
                            .expect("extract stage failed");
                        black_box(
                            post_process((events, sp.clone()), &post_params)
                                .expect("post stage failed")
                                .0,
                        );
                    }
                },
            );
        }
    }
}
