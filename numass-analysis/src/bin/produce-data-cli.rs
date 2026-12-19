//! Основная обработка данных сеанса
//!
//! Скрипт:
//! - объединяет точки в группы по HV (с учетом мониторинга)
//! - каждую группу переводит в формат [ProducedPoint]
//! - сохраняет все получившиеся [ProducedPoint] в tsv таблицу
//!
//! На вход принимается yaml файл со структурой [Opts]
//!
use std::{collections::BTreeMap, ops::Range, path::PathBuf, sync::Arc, vec};

use clap::Parser;
use indicatif::ProgressStyle;
use serde::{Deserialize, Serialize, de::Error as _};
use tokio::sync::Mutex;

use numass_analysis::CorrectionCoeffs;
use numass_processing::{
    postprocess::{PostProcessParams, PostProcessStep},
    preprocess::PreprocessParams,
    process::ProcessParams,
    storage::process_point,
    types::{FrameEvent, second},
};

#[cfg(target_family = "unix")]
use tikv_jemallocator::Jemalloc;
#[cfg(target_family = "unix")]
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

enum Ranges {
    Singles,
    Doubles,
    Tripples,
    Quadriples,
}

impl Ranges {
    fn values(&self) -> Range<f32> {
        match self {
            Ranges::Singles => 4.0..19.5,
            Ranges::Doubles => 19.5..35.0,
            Ranges::Tripples => 35.0..45.0,
            Ranges::Quadriples => 45.0..60.0,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct ProducedPoint {
    u_sp: u16,
    unders: f64,
    singles: f64,
    doubles: f64,
    tripples: f64,
    quadriples: f64,
    triggers: usize,
    bad: usize,
    time: f64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct Set {
    exclude: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct Opts {
    db_root: PathBuf,
    run: String,
    groups: BTreeMap<String, BTreeMap<String, Set>>,
    processing: ProcessParams,
    #[serde(deserialize_with = "deserialize_post_processing")]
    post_processing: PostProcessParams,
    monitor: Option<PathBuf>,
}

fn deserialize_post_processing<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<PostProcessParams, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PostProcessing {
        steps: Vec<serde_yaml::Value>,
    }

    let config = PostProcessing::deserialize(deserializer)?;
    let mut steps = Vec::with_capacity(config.steps.len());
    for (index, step) in config.steps.into_iter().enumerate() {
        // produce-batch.sh uses singleton maps; serde_yaml also accepts !Variant tags.
        let parsed = match step {
            serde_yaml::Value::Mapping(_) => serde_yaml::with::singleton_map::deserialize(step),
            _ => PostProcessStep::deserialize(step),
        };
        steps.push(
            parsed.map_err(|err| {
                D::Error::custom(format!("post_processing.steps[{index}]: {err}"))
            })?,
        );
    }
    Ok(PostProcessParams { steps })
}

#[derive(Parser, Debug, Clone)]
#[clap(author, version, about, long_about = None)]
pub struct Arg {
    /// Path to the config file in yaml format
    pub config_file: PathBuf,
}

#[tokio::main] // TODO adjust worker_threads ( #[tokio::main(worker_threads = ?)] )
async fn main() -> std::process::ExitCode {
    let args = Arg::parse();
    let config = args.config_file.display();
    let file = match std::fs::File::open(&args.config_file) {
        Ok(file) => file,
        Err(err) => {
            eprintln!("Cannot open config {config}: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let opts: Opts = match serde_yaml::from_reader(file) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("Invalid YAML config {config}: {err}");
            return std::process::ExitCode::FAILURE;
        }
    };

    let mut points = BTreeMap::new();

    opts.groups.iter().for_each(|(group_name, group)| {
        group.iter().for_each(|(set_num, set)| {
            let set_directory = opts
                .db_root
                .join(opts.run.clone())
                .join(group_name.clone())
                .join(format!("set_{}", set_num));

            let files = std::fs::read_dir(&set_directory)
                .unwrap_or_else(|_| panic!("Failed to read directory: {:?}", set_directory))
                .filter_map(|file| {
                    if let Ok(file) = file {
                        let file_name = file.file_name().into_string().unwrap();
                        if file_name.starts_with('p') {
                            if let Some(exclude) = &set.exclude {
                                if exclude.iter().any(|ex| file_name.contains(ex)) {
                                    None
                                } else {
                                    Some(file.path())
                                }
                            } else {
                                Some(file.path())
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                });

            for point in files {
                let point_name = point.file_name().unwrap().to_str().unwrap().to_owned();

                if let Some(exclude) = &set.exclude
                    && exclude.iter().any(|ex| point_name.contains(ex))
                {
                    continue;
                }

                let u_sp = {
                    let point_name = point_name.as_str();

                    if point_name.ends_with(".df") {
                        point_name[point_name.len() - 9..point_name.len() - 4]
                            .parse::<u16>()
                            .unwrap()
                    } else {
                        point_name[point_name.len() - 6..point_name.len() - 1]
                            .parse::<u16>()
                            .unwrap()
                    }
                };

                points.entry(u_sp).or_insert(vec![]).push(point);
            }
        })
    });

    let coeffs = Arc::new(
        opts.monitor
            .map(|filepath| CorrectionCoeffs::load(filepath.to_str().unwrap())),
    );

    let pb = indicatif::ProgressBar::new(points.len() as u64);
    pb.set_style(
        ProgressStyle::with_template("[{elapsed_precise}] {bar} {pos:>7}/{len:7} {msg}").unwrap(),
    );
    let pb: Arc<Mutex<indicatif::ProgressBar>> = Arc::new(Mutex::new(pb));

    let table = Arc::new(Mutex::new(BTreeMap::new()));

    let handles = points
        .iter()
        .map(|(u_sp, points)| {
            let u_sp_v = *u_sp;
            let u_sp_kev = u_sp_v as f32 / 1000.0;

            let unders = 4.0..(u_sp_kev - 4.0);

            let points = points.clone();
            let table = Arc::clone(&table);
            let pb: Arc<Mutex<indicatif::ProgressBar>> = Arc::clone(&pb);
            let coeffs = Arc::clone(&coeffs);

            let processing = opts.processing.clone();
            let post_processing = opts.post_processing.clone();
            // Прежняя эвристика: эффективное время берётся, когда включены
            // и слияние событий, и вырезание плохих блоков.
            let effective_time = post_processing.contains(&PostProcessStep::DropBadBlocks {})
                && post_processing
                    .steps
                    .iter()
                    .any(|step| matches!(step, PostProcessStep::MergeEvents { .. }));

            tokio::spawn(async move {
                // let mut hist = PointHistogram::new(hist_params.range, hist_params.bins);

                let mut out_point = ProducedPoint {
                    u_sp: u_sp_v,
                    unders: 0.0,
                    singles: 0.0,
                    doubles: 0.0,
                    tripples: 0.0,
                    quadriples: 0.0,
                    triggers: 0,
                    bad: 0,
                    time: 0.0,
                };

                for filepath in points {
                    let monitor_coeff = if let Some(coeffs) = coeffs.as_ref() {
                        coeffs.get_by_index(&filepath) as f64
                    } else {
                        1.0 // Default to 1.0 if no coefficients are provided (needed for Background)
                    };

                    let (frames, preprocess) = process_point(
                        &filepath,
                        &PreprocessParams::default(),
                        &processing,
                        Some(&post_processing),
                    )
                    .await
                    .expect("process")
                    .expect("point")
                    .1
                    .unwrap();

                    out_point.triggers += frames.len();

                    frames.iter().for_each(|(_, events)| {
                        let mut is_bad = false;

                        if events.is_empty() {
                        } else {
                            events.iter().for_each(|(_, event)| match event {
                                FrameEvent::Event { amplitude, .. } => {
                                    if unders.contains(amplitude) {
                                        out_point.unders += monitor_coeff;
                                    } else if (Ranges::Singles.values()).contains(amplitude) {
                                        out_point.singles += monitor_coeff;
                                    } else if (Ranges::Doubles.values()).contains(amplitude) {
                                        out_point.doubles += monitor_coeff;
                                    } else if (Ranges::Tripples.values()).contains(amplitude) {
                                        out_point.tripples += monitor_coeff;
                                    } else if (Ranges::Quadriples.values()).contains(amplitude) {
                                        out_point.quadriples += monitor_coeff;
                                    }
                                }
                                FrameEvent::Reset { .. } => {
                                    is_bad = true;
                                }
                                FrameEvent::Overflow { .. } => {
                                    is_bad = true;
                                }
                                FrameEvent::Frame { .. } => {}
                            })
                        }

                        if is_bad {
                            out_point.bad += 1;
                        }
                    });

                    if effective_time {
                        out_point.time += preprocess.effective_time().get::<second>();
                    } else {
                        out_point.time += 30.0; // TODO: remove hardcode
                    }
                }

                table.lock().await.insert(u_sp_v, out_point);
                pb.lock().await.inc(1)
            })
        })
        .collect::<Vec<_>>();

    for handle in handles {
        handle.await.unwrap();
    }

    let mut table_data = format!(
        "u_sp\tunders(4.0..U_sp-4.0)\tsingles({:?})\tdoubles({:?})\ttripples({:?})\tquadriples({:?})\ttriggers\tbad\ttime\n",
        Ranges::Singles.values(),
        Ranges::Doubles.values(),
        Ranges::Tripples.values(),
        Ranges::Quadriples.values()
    );
    table
        .try_lock()
        .unwrap()
        .clone()
        .iter()
        .for_each(|(u_sp, point)| {
            table_data.push_str(&format!(
                "{u_sp}\t{unders}\t{singles}\t{doubles}\t{tripples}\t{quadriples}\t{triggers}\t{bad}\t{time}\n",
                unders = point.unders.round() as u64,
                singles = point.singles.round() as u64,
                doubles = point.doubles.round() as u64,
                tripples = point.tripples.round() as u64,
                quadriples = point.quadriples.round() as u64,
                triggers = point.triggers,
                bad = point.bad,
                time = point.time
            ));
        });

    std::fs::write(args.config_file.with_extension("tsv"), table_data).unwrap();
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(steps: &str) -> Result<Opts, serde_yaml::Error> {
        serde_yaml::from_str(&format!(
            "db_root: data\nrun: test\ngroups: {{}}\n\
             processing: {{algorithm: !Max {{}}, convert_to_kev: true}}\n\
             post_processing:\n  steps:\n{steps}"
        ))
    }

    #[test]
    fn unknown_yaml_step_reports_its_name_and_position() {
        for step in [
            "GroupByTime: {max_gap_ns: 5000}",
            "!GroupByTime {max_gap_ns: 5000}",
        ] {
            let error = config(&format!("    - DropBadBlocks: {{}}\n    - {step}"))
                .unwrap_err()
                .to_string();
            assert!(error.contains("post_processing.steps[1]"), "{error}");
            assert!(error.contains("GroupByTime"), "{error}");
        }
    }

    #[test]
    fn batch_template_uses_the_same_pipeline_as_tagged_yaml() {
        let (_, template) = include_str!("../../produce-batch.sh")
            .split_once("<<-EOM\n")
            .unwrap();
        let (yaml, _) = template.split_once("\nEOM").unwrap();
        let batch: Opts = serde_yaml::from_str(yaml).unwrap();
        let tagged =
            config("    - !DropBadBlocks {}\n    - !MergeEvents {channel_rule: LegacyTopology}")
                .unwrap();
        assert!(tagged.monitor.is_none());
        assert_eq!(batch.post_processing, tagged.post_processing);
        assert!(matches!(
            batch.post_processing.steps.as_slice(),
            [
                PostProcessStep::DropBadBlocks {},
                PostProcessStep::MergeEvents {
                    channel_rule: numass_processing::postprocess::MergeChannelRule::LegacyTopology
                }
            ]
        ));
    }
}
