use std::{path::PathBuf, sync::Arc};

use crate::RepairStats;
use egui::{Color32, Visuals, mutex::Mutex};
use egui_plot::{GridMark, Legend, VLine};
use numass_processing::{
    histogram::PointHistogram,
    numass::{NumassMeta, Reply, protos::rsb_event},
    prepare::prepare_point,
    preprocess::{CUTOFF_BIN_SIZE, StaticPointParams},
    storage::{load_meta, load_point},
    types::{Time, millisecond, nanosecond, nanoseconds, second, time_ns},
    utils::{format_time, plot_hover_label},
};

#[cfg(not(target_arch = "wasm32"))]
use tokio::spawn;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local as spawn;

pub struct TriggerViewer {
    meta: Arc<Mutex<Option<NumassMeta>>>,
    point: Arc<Mutex<Option<rsb_event::Point>>>,
    trigger_density: Arc<Mutex<Option<PointHistogram>>>,
    stats: Arc<Mutex<RepairStats>>,
    static_params: Arc<Mutex<Option<StaticPointParams>>>,
    /// Ошибка загрузки/парсинга точки или неподходящей меты: показывается
    /// вместо spinner, вьюер не падает.
    error: Arc<Mutex<Option<String>>>,

    /// bin size in ms
    bin_size: u64,
    per_channel: bool,
}

impl TriggerViewer {
    pub fn init_with_point(filepath: PathBuf) -> Self {
        let viewer = TriggerViewer {
            meta: Arc::new(Mutex::new(None)),
            point: Arc::new(Mutex::new(None)),
            stats: Arc::new(Mutex::new(RepairStats::default())),
            static_params: Arc::new(Mutex::new(None)),
            trigger_density: Arc::new(Mutex::new(None)),
            error: Arc::new(Mutex::new(None)),
            bin_size: 10,
            per_channel: false,
        };

        let meta = Arc::clone(&viewer.meta);
        let point = Arc::clone(&viewer.point);
        let trigger_density = Arc::clone(&viewer.trigger_density);
        let stats = Arc::clone(&viewer.stats);
        let static_params = Arc::clone(&viewer.static_params);
        let error = Arc::clone(&viewer.error);
        let limit_ms = viewer.bin_size;

        spawn(async move {
            // Err меты (файл исчез, битый заголовок) — в банер ошибки, как и load_point.
            let meta_local = match load_meta(&filepath).await {
                Ok(meta_local) => meta_local,
                Err(err) => {
                    *error.lock() = Some(err.to_string());
                    return;
                }
            };
            meta.lock().clone_from(&meta_local);

            match load_point(&filepath).await {
                Err(err) => {
                    // Битый файл — не паника: вьюер показывает ошибку вместо данных.
                    *error.lock() = Some(err.to_string());
                    return;
                }
                Ok(point_local) => {
                    // Ремонт таймстампов — один раз на точку, до построения
                    // плотности и bad-block detection.
                    let prepared = match prepare_point(meta_local.as_ref(), point_local, true) {
                        Ok(prepared) => prepared,
                        Err(err) => {
                            *error.lock() = Some(err.to_string());
                            return;
                        }
                    };

                    // TODO: optimize to prevent double processing of point data
                    let static_params_local =
                        match StaticPointParams::from_point(meta_local.clone(), &prepared.point) {
                            Ok(params) => params,
                            Err(err) => {
                                *error.lock() = Some(err.to_string());
                                return;
                            }
                        };
                    *static_params.lock() = Some(static_params_local);
                    *stats.lock() = prepared.stats;

                    *point.lock() = Some(prepared.point);
                }
            }

            if let Some(NumassMeta::Reply(Reply::AcquirePoint {
                acquisition_time, ..
            })) = meta_local
            {
                TriggerViewer::calc_density(
                    point,
                    trigger_density,
                    Time::new::<millisecond>(limit_ms as f64),
                    Time::new::<second>(f64::from(acquisition_time)),
                )
                .await;
            } else {
                *error.lock() = Some("point metadata is not an acquired point".to_owned());
            }
        });

        viewer
    }

    /// Calculates the density of triggers over time.
    ///
    /// Точка уже подготовлена [`prepare_point`]: её времена нормализованы
    /// и сегменты сбоя стоят на своей шкале. Ось растягивается до конца
    /// подготовленной шкалы, чтобы поправленные триггеры были видны.
    ///
    /// # Arguments
    /// * `bin_size` - A size of each time bin.
    /// * `acquisition_time` - Total acquisition time.
    ///
    async fn calc_density(
        point: Arc<Mutex<Option<rsb_event::Point>>>,
        trigger_density: Arc<Mutex<Option<PointHistogram>>>,
        bin_size: Time,
        acquisition_time: Time,
    ) {
        if let Some(point) = point.lock().as_ref() {
            let max_time = point
                .channels
                .iter()
                .flat_map(|channel| channel.blocks.iter())
                .flat_map(|block| block.frames.iter())
                .map(|frame| frame.time)
                .max()
                .unwrap_or(0);
            let range_end = max_time.max(time_ns(acquisition_time)) + 1; // add() не считает значение точно на границе
            let mut trigger_density_local = PointHistogram::new_step(
                0.0..range_end as f32,
                bin_size.get::<nanosecond>() as f32,
            );

            for channel in &point.channels {
                for block in &channel.blocks {
                    for frame in &block.frames {
                        trigger_density_local.add(channel.id as u8, frame.time as f32);
                    }
                }
            }

            *trigger_density.lock() = Some(trigger_density_local);
        }
    }
}

impl eframe::App for TriggerViewer {
    #[allow(unused_variables)]
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.set_visuals(Visuals::dark());

        egui::Panel::left("left").show(ui, |ui| {
            egui::Panel::bottom("version").show(ui, |ui| {
                crate::version_label(ui);
            });

            ui.add(egui::Slider::new(&mut self.bin_size, 1..=1_000).text("bin size (ms)"));
            ui.checkbox(&mut self.per_channel, "show each channel");
            if ui.button("apply").clicked() {
                *self.trigger_density.lock() = None;

                let point = Arc::clone(&self.point);
                let trigger_density = Arc::clone(&self.trigger_density);
                let error = Arc::clone(&self.error);
                let limit_ms = self.bin_size;

                let meta = self.meta.lock().clone();
                spawn(async move {
                    if let Some(NumassMeta::Reply(Reply::AcquirePoint {
                        acquisition_time, ..
                    })) = meta
                    {
                        *error.lock() = None;
                        TriggerViewer::calc_density(
                            point,
                            trigger_density,
                            Time::new::<millisecond>(limit_ms as f64),
                            Time::new::<second>(f64::from(acquisition_time)),
                        )
                        .await;
                    } else {
                        *error.lock() = Some("point metadata is not an acquired point".to_owned());
                    }
                });
            }
            ui.separator();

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
                            bad_blocks.iter().for_each(|idx| {
                                plot_ui.vline(
                                    VLine::new("BAD", CUTOFF_BIN_SIZE as f64 * (*idx as f64))
                                        .color(Color32::WHITE),
                                );
                                plot_ui.vline(
                                    VLine::new("BAD", CUTOFF_BIN_SIZE as f64 * ((*idx + 1) as f64))
                                        .color(Color32::WHITE),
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
