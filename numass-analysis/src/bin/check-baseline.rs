use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use dataforge::DFMessage;
use numass_processing::{
    numass::{self, protos::rsb_event::Point},
    preprocess::{PreprocessParams, apply_waveforms_owned, histogram_peaks, samples_histogram},
};
use plotly::{
    Plot, Scatter,
    common::{ErrorData, ErrorType},
};
use protobuf::Message;

use statrs::statistics::Statistics;
use unzip3::Unzip3;

#[tokio::main]
async fn main() {
    let data_root = PathBuf::from("/data-fast/numass-server/2024_11/Tritium_2_1/set_2");
    let baseline_plot = Arc::new(Mutex::new(BTreeMap::new()));

    let pb = Arc::new(Mutex::new(indicatif::ProgressBar::new(
        std::fs::read_dir(&data_root).unwrap().count() as u64,
    )));
    let handles = std::fs::read_dir(&data_root)
        .unwrap()
        .flatten()
        .map(|file| {
            let baseline_plot = Arc::clone(&baseline_plot);
            let pb = Arc::clone(&pb);
            tokio::spawn(async move {
                // Слот ограничителя: точка в работе стоит больше своего файла.
                let _slot = numass_processing::limits::acquire().await;
                if let Ok(DFMessage {
                    meta: numass::Reply::AcquirePoint { start_time, .. },
                    data: Some(data),
                }) = dataforge::read_df_message::<numass::Reply>(
                    &mut tokio::fs::File::open(file.path()).await.unwrap(),
                )
                .await
                {
                    // println!("{file:?}")

                    let point = Point::parse_from_bytes(&data).unwrap();

                    let channels = point
                        .channels
                        .iter()
                        .map(|channel| channel.id as u8)
                        .collect::<Vec<_>>();
                    let filtered = apply_waveforms_owned(
                        point,
                        &PreprocessParams::trapezoid_fir().steps,
                        None,
                        None,
                    )
                    .expect("preprocess")
                    .processed;
                    let baseline = histogram_peaks(&samples_histogram(
                        &filtered,
                        numass_processing::preprocess::POINT_BASELINE_MIN,
                        numass_processing::preprocess::POINT_BASELINE_MAX,
                        numass_processing::preprocess::POINT_BASELINE_STEP,
                    ));
                    println!("{baseline:?}");

                    channels.iter().for_each(|ch| {
                        let baseline = filtered
                            .values()
                            .filter_map(|frame| frame.get(ch))
                            .flat_map(|channel| channel.samples.as_slice().iter().map(|value| value.to_f32()))
                            .map(|val| (val - baseline[*ch as usize]) as f64)
                            .collect::<Vec<_>>();
                        if !baseline.is_empty() {
                            let dev = baseline.as_slice().std_dev();
                            let mean = baseline.mean();

                            let mut baseline_plot = baseline_plot.lock().unwrap();
                            baseline_plot
                                .entry(*ch)
                                .or_insert(vec![])
                                .push((start_time, mean, dev))
                        }
                    });
                    pb.lock().unwrap().inc(1)
                }
            })
        })
        .collect::<Vec<_>>();

    for handle in handles {
        handle.await.unwrap();
    }
    pb.lock().unwrap().finish();

    let mut plot = Plot::new();

    for (ch_name, data) in baseline_plot.lock().unwrap().clone() {
        let mut data = data.clone();
        data.sort_by_key(|(time, _, _)| *time);

        let (x, y, err) = data.into_iter().unzip3::<Vec<_>, Vec<f64>, Vec<f64>>();

        let trace = Scatter::new(x, y)
            .name(format!("ch# {ch_name}"))
            .error_y(ErrorData::new(ErrorType::Data).array(err));

        plot.add_trace(trace);
    }

    let layout = plotly::Layout::new()
        .title(plotly::common::Title::new(data_root.to_str().unwrap()))
        .height(1000);
    plot.set_layout(layout);
    plot.show();
}
