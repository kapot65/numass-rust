//! Построение спектра амплитуд для одной точки
//! Используется для визуализации определения базовой линии

use std::path::PathBuf;

use numass_processing::{
    preprocess::{
        POINT_BASELINE_MAX, POINT_BASELINE_MIN, POINT_BASELINE_STEP, PreprocessParams,
        apply_waveforms, extract_waveforms_corrected, samples_histogram,
    },
    storage::load_point,
};
use plotly::Plot;

#[tokio::main]
async fn main() {
    // let path = "/data-fast/numass-server/2024_11/Tritium_3/set_2/p0(30s)(HV1=14000)";
    let path = "/data-fast/numass-server/2024_11/Tritium_3/set_1/p196(20s)(HV1=10000)";
    // no-GUI: битая точка — паника.
    let point = load_point(&PathBuf::from(path)).await.expect("load point");
    let waveforms = extract_waveforms_corrected(&point);
    let filtered =
        apply_waveforms(&waveforms, &PreprocessParams::trapezoid_fir().steps).expect("preprocess");
    let amps = samples_histogram(
        &filtered,
        POINT_BASELINE_MIN,
        POINT_BASELINE_MAX,
        POINT_BASELINE_STEP,
    );

    let mut plot = Plot::new();

    amps.draw_plotly_each_channel(&mut plot);

    let layout = plotly::Layout::new()
        .title(plotly::common::Title::new(&format!(
            "Amp Spectrum for baselines for {path}"
        )))
        .height(1000);
    plot.set_layout(layout);
    plot.show();
}
