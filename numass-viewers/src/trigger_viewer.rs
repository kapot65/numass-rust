use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::RepairStats;
use egui::{Color32, mutex::Mutex};
use egui_plot::{GridMark, Legend, VLine};
use numass_processing::{
    histogram::PointHistogram,
    numass::{NumassMeta, Reply, protos::rsb_event},
    prepare::{PreparedPoint, prepare_point},
    preprocess::TimestampParams,
    preprocess::{CUTOFF_BIN_SIZE, PreprocessParams, StaticPointParams},
    storage::{load_meta, load_point},
    types::{Time, millisecond, nanosecond, nanoseconds, second, time_ns},
    utils::{format_time, plot_hover_label, timeline_bound},
};

#[cfg(not(target_arch = "wasm32"))]
use tokio::spawn;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local as spawn;

pub struct TriggerViewer {
    filepath: PathBuf,
    /// Для этого вьювера важны только настройки `timestamps`:
    /// waveform-шаги здесь не применяются.
    preprocess: PreprocessParams,
    meta: Arc<Mutex<Option<NumassMeta>>>,
    point: Arc<Mutex<Option<rsb_event::Point>>>,
    trigger_density: Arc<Mutex<Option<PointHistogram>>>,
    stats: Arc<Mutex<RepairStats>>,
    static_params: Arc<Mutex<Option<StaticPointParams>>>,
    /// Ошибка загрузки/парсинга точки или подготовки: показывается
    /// вместо spinner, вьюер не падает.
    error: Arc<Mutex<Option<String>>>,

    /// bin size in ms
    bin_size: u64,
    per_channel: bool,
    /// Номер загрузки: ответ устаревшей перезагрузки не перезаписывает новую.
    generation: Arc<Mutex<u64>>,
}

impl TriggerViewer {
    pub fn init_with_point(filepath: PathBuf, preprocess: PreprocessParams) -> Self {
        let mut viewer = TriggerViewer {
            filepath,
            preprocess,
            meta: Arc::new(Mutex::new(None)),
            point: Arc::new(Mutex::new(None)),
            stats: Arc::new(Mutex::new(RepairStats::default())),
            static_params: Arc::new(Mutex::new(None)),
            trigger_density: Arc::new(Mutex::new(None)),
            error: Arc::new(Mutex::new(None)),
            bin_size: 10,
            per_channel: false,
            generation: Arc::new(Mutex::new(0)),
        };
        viewer.reload();
        viewer
    }

    /// Перечитывает точку с текущими настройками `timestamps`.
    fn reload(&mut self) {
        *self.meta.lock() = None;
        *self.point.lock() = None;
        *self.static_params.lock() = None;
        *self.trigger_density.lock() = None;
        *self.stats.lock() = RepairStats::default();
        *self.error.lock() = None;

        let filepath = self.filepath.clone();
        let timestamps = self.preprocess.timestamps;
        let bin_size = Time::new::<millisecond>(self.bin_size as f64);

        let meta = Arc::clone(&self.meta);
        let point = Arc::clone(&self.point);
        let trigger_density = Arc::clone(&self.trigger_density);
        let stats = Arc::clone(&self.stats);
        let static_params = Arc::clone(&self.static_params);
        let error = Arc::clone(&self.error);
        let counter = Arc::clone(&self.generation);

        let generation = {
            let mut generation = self.generation.lock();
            *generation += 1;
            *generation
        };

        spawn(async move {
            load_trigger_view(
                &filepath,
                timestamps,
                bin_size,
                generation,
                meta,
                point,
                trigger_density,
                stats,
                static_params,
                error,
                counter,
            )
            .await;
        });
    }
}

#[allow(clippy::too_many_arguments)]
async fn load_trigger_view(
    filepath: &Path,
    timestamps: TimestampParams,
    bin_size: Time,
    generation: u64,
    meta_slot: Arc<Mutex<Option<NumassMeta>>>,
    point_slot: Arc<Mutex<Option<rsb_event::Point>>>,
    density_slot: Arc<Mutex<Option<PointHistogram>>>,
    stats_slot: Arc<Mutex<RepairStats>>,
    params_slot: Arc<Mutex<Option<StaticPointParams>>>,
    error_slot: Arc<Mutex<Option<String>>>,
    counter: Arc<Mutex<u64>>,
) {
    let loaded = load_trigger_data(filepath, timestamps, bin_size).await;

    // Держим счётчик на время записи: новая перезагрузка не должна
    // подменить состояние между проверкой и записью.
    let counter = counter.lock();
    if *counter != generation {
        return;
    }

    match loaded {
        Ok((meta, prepared, static_params, density)) => {
            *meta_slot.lock() = meta;
            *params_slot.lock() = static_params;
            *stats_slot.lock() = prepared.stats;
            *density_slot.lock() = Some(density);
            *point_slot.lock() = Some(prepared.point);
        }
        Err(message) => *error_slot.lock() = Some(message),
    }
}

type LoadedTriggerView = (
    Option<NumassMeta>,
    PreparedPoint,
    Option<StaticPointParams>,
    PointHistogram,
);

async fn load_trigger_data(
    filepath: &Path,
    timestamps: TimestampParams,
    bin_size: Time,
) -> Result<LoadedTriggerView, String> {
    // Err меты (файл исчез, битый заголовок) — в банер ошибки, как и load_point.
    let meta = load_meta(filepath).await.map_err(|err| err.to_string())?;
    let point = load_point(filepath).await.map_err(|err| err.to_string())?;

    // Ремонт таймстампов — один раз на точку, до построения плотности
    // и bad-block detection.
    let prepared =
        prepare_point(meta.as_ref(), point, timestamps).map_err(|err| err.to_string())?;

    // Без acquisition-меты статические параметры неизвестны; ремонт при
    // этом уже выключен пользователем явно.
    let static_params = if matches!(&meta, Some(NumassMeta::Reply(Reply::AcquirePoint { .. }))) {
        Some(
            StaticPointParams::from_prepared_point(meta.clone(), &prepared.point)
                .map_err(|err| err.to_string())?,
        )
    } else {
        None
    };

    // Без ремонта сырые таймстампы могут быть далеко за acquisition:
    // ограничиваем физическую шкалу, чтобы не создать миллиарды бинов.
    let bound = (!timestamps.repair)
        .then(|| timeline_bound(meta.as_ref()))
        .flatten();
    let density = density_for(&prepared.point, bin_size, acquisition_ns(&meta), bound);

    Ok((meta, prepared, static_params, density))
}

/// Плотность триггеров по времени уже подготовленной точки.
///
/// Ось растягивается до конца подготовленной шкалы (и acquisition time,
/// если она известна), чтобы поправленные триггеры были видны.
fn density_for(
    point: &rsb_event::Point,
    bin_size: Time,
    acquisition_ns: Option<u64>,
    bound: Option<u64>,
) -> PointHistogram {
    let mut max_time = acquisition_ns.unwrap_or(0);
    for channel in &point.channels {
        for block in &channel.blocks {
            for frame in &block.frames {
                max_time = max_time.max(frame.time);
            }
        }
    }

    // Физическая граница: acquisition + 1 s, если ремонт выключен.
    // Иначе доверяем подготовленным временам, а гистограмма сама
    // ограничивает число бинов.
    let range_end = bound.unwrap_or(max_time).min(max_time) + 1; // add() не считает значение точно на границе
    let mut density =
        PointHistogram::new_step(0.0..range_end as f32, bin_size.get::<nanosecond>() as f32);

    for channel in &point.channels {
        for block in &channel.blocks {
            for frame in &block.frames {
                density.add(channel.id as u8, frame.time as f32);
            }
        }
    }

    density
}

fn acquisition_ns(meta: &Option<NumassMeta>) -> Option<u64> {
    match meta {
        Some(NumassMeta::Reply(Reply::AcquirePoint {
            acquisition_time, ..
        })) => Some(time_ns(Time::new::<second>(f64::from(*acquisition_time)))),
        _ => None,
    }
}

impl eframe::App for TriggerViewer {
    #[allow(unused_variables)]
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::set_theme(&ctx);

        egui::Panel::left("left").show(ui, |ui| {
            egui::Panel::bottom("version").show(ui, |ui| {
                crate::version_label(ui);
            });

            ui.add(egui::Slider::new(&mut self.bin_size, 1..=1_000).text("bin size (ms)"));
            ui.checkbox(&mut self.per_channel, "show each channel");
            if ui.button("apply").clicked() {
                let acquisition = acquisition_ns(&self.meta.lock());
                let bin_size = Time::new::<millisecond>(self.bin_size as f64);
                let bound = (!self.preprocess.timestamps.repair)
                    .then(|| timeline_bound(self.meta.lock().as_ref()))
                    .flatten();
                let density = self
                    .point
                    .lock()
                    .as_ref()
                    .map(|point| density_for(point, bin_size, acquisition, bound));
                *self.trigger_density.lock() = density;
            }
            ui.separator();

            let timestamps = self.preprocess.timestamps.input_row(ui);
            if timestamps != self.preprocess.timestamps {
                self.preprocess.timestamps = timestamps;
                self.reload();
            }

            if let Some(NumassMeta::Reply(Reply::AcquirePoint {
                acquisition_time, ..
            })) = self.meta.lock().as_ref()
            {
                ui.label(format!(
                    "acquisition_time: {}",
                    format_time(Time::new::<second>(f64::from(*acquisition_time)))
                ));
            }
        });

        if let Some(trigger_density) = self.trigger_density.lock().as_ref() {
            egui::CentralPanel::default().show(ui, |ui| {
                if let Some(label) = self.stats.lock().label("frame") {
                    ui.weak(label);
                }

                egui_plot::Plot::new("triggers")
                    .legend(Legend::default())
                    .x_axis_label("Time")
                    .x_axis_formatter(|GridMark { value, .. }, _| format_time(nanoseconds(value)))
                    // ось — время точки, а не отсчёты АЦП: сырое значение в нс
                    .label_formatter(|pos| {
                        plot_hover_label(pos, |x| Some(format_time(nanoseconds(x))), |_| None)
                    })
                    .show(ui, |plot_ui| {
                        if self.per_channel {
                            trigger_density.draw_egui_each_channel(plot_ui, None);
                        } else {
                            trigger_density.draw_egui(plot_ui, None, None, None)
                        }

                        if let Some(StaticPointParams { bad_blocks, .. }) =
                            &self.static_params.lock().as_ref()
                        {
                            // В print mode фон светлый — белые линии невидимы.
                            let bad_color = if numass_processing::print_mode::enabled() {
                                Color32::BLACK
                            } else {
                                Color32::WHITE
                            };
                            bad_blocks.iter().for_each(|idx| {
                                plot_ui.vline(
                                    VLine::new("BAD", CUTOFF_BIN_SIZE as f64 * (*idx as f64))
                                        .color(bad_color)
                                        .width(numass_processing::print_mode::width(1.0)),
                                );
                                plot_ui.vline(
                                    VLine::new("BAD", CUTOFF_BIN_SIZE as f64 * ((*idx + 1) as f64))
                                        .color(bad_color)
                                        .width(numass_processing::print_mode::width(1.0)),
                                );
                            });
                        }
                    });
            });
        } else {
            egui::CentralPanel::default().show(ui, |ui| {
                // Ошибка загрузки/парсинга — текст вместо spinner.
                if let Some(error) = &*self.error.lock() {
                    ui.label(
                        egui::RichText::new(error)
                            .monospace()
                            .color(ui.visuals().error_fg_color),
                    );
                } else {
                    ui.spinner();
                }
            });
        }
    }
}
