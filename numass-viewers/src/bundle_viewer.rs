use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use crate::{ChunkedData, TimestampStats};
use egui::{Visuals, mutex::Mutex};
use egui_plot::{Legend, Points};
use numass_processing::{
    error::NumassError,
    numass::{NumassMeta, protos::rsb_event},
    postprocess::{PostProcessParams, post_process},
    preprocess::{PreprocessParams, StaticPointParams, extract_waveforms},
    process::{ProcessParams, extract_processed},
    storage::{load_meta, load_point},
    types::{FrameEvent, Time, millisecond, nanosecond, nanoseconds, time_ns},
    utils::{
        RepairedTimes, acquisition_time, color_for_index, format_time, repair_frame_times,
        timestamps_bound, waveform_hover_label,
    },
    widgets::UserInput,
};

#[cfg(not(target_arch = "wasm32"))]
use tokio::spawn;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local as spawn;

type Chunk = Vec<(u8, Time, f32)>;

pub struct BundleViewer {
    point: Arc<Mutex<Option<rsb_event::Point>>>, // TODO: redownload point instead of storing?
    meta: Arc<Mutex<Option<NumassMeta>>>,        // TODO: redownload meta instead of storing?

    preprocess: PreprocessParams,
    process: ProcessParams,
    post_process: PostProcessParams,
    limit_ms: u64,

    data: Arc<Mutex<Option<ChunkedData<Chunk>>>>,
    current_chunk: usize,
    /// Ошибка пайплайна (скриптовый шаг): рисуется банером, снимается
    /// успешным recalculate (кнопка apply).
    error: Arc<Mutex<Option<String>>>,
}

/// Раскладывает события по чанкам длиной `limit`.
///
/// Времена кадров (ключи событий, `BTreeMap` — по возрастанию) проходят
/// тот же ремонт, что и кадры point-viewer: [`repair_frame_times`] ставит
/// сегменты сбоя следом за валидной шкалой вместо отбрасывания. События
/// кадров с невосстановимым временем не рисуются и попадают в
/// `stats.dropped`; сколько поправлено и с какой поправкой — `stats`.
/// Без `acquisition_time` (нет мета) границы и ремонта нет.
async fn point_to_chunks(
    meta: Option<NumassMeta>,
    point: rsb_event::Point,
    preprocess: PreprocessParams,
    process: ProcessParams,
    postprocess: PostProcessParams,
    limit: Time,
) -> Result<ChunkedData<Chunk>, NumassError> {
    let limit_ns = time_ns(limit);
    let bound_ns = acquisition_time(meta.clone()).map(timestamps_bound);

    // Тело `extract_events` с разносом: скриптовый шаг — через `worker`
    // (wasm: отдельный worker-модуль; native: прямой вызов), остальное — локально.
    let meta_params = StaticPointParams::from_point(meta.clone(), &point)?;
    let raw = extract_waveforms(&point);
    let processed =
        crate::worker::apply_waveforms_with(&raw, &preprocess.steps, Some(&meta_params)).await?;
    let (events, _) = post_process(
        (extract_processed(&processed, &raw, &process)?, meta_params),
        &postprocess,
    )?;

    let frame_times: Vec<u64> = events.keys().copied().collect();
    let (frame_times, mut stats) = match bound_ns {
        Some(bound) => {
            let RepairedTimes {
                times,
                repaired,
                shifts_ns,
            } = repair_frame_times(&frame_times, bound);
            (
                times,
                TimestampStats {
                    repaired,
                    shifts_ns,
                    dropped: 0,
                },
            )
        }
        // без метаданных времена не проверяем — как раньше
        None => (
            frame_times.iter().map(|&time| Some(time)).collect(),
            TimestampStats::default(),
        ),
    };

    let mut chunks = vec![vec![]];

    for ((_, timed_event), frame_time) in events.into_iter().zip(frame_times) {
        let Some(frame_time) = frame_time else {
            // Время кадра невосстановимо: его события не рисуем.
            stats.dropped += timed_event
                .iter()
                .filter(|(_, event)| matches!(event, FrameEvent::Event { .. }))
                .count();
            continue;
        };

        for (offset, event) in timed_event {
            if let FrameEvent::Event {
                channel, amplitude, ..
            } = event
            {
                let time = frame_time + offset as u64;
                let chunk_num = (time / limit_ns) as usize;

                while chunks.len() < chunk_num + 1 {
                    chunks.push(vec![])
                }

                chunks[chunk_num].push((channel, nanoseconds((time % limit_ns) as f64), amplitude));
            }
        }
    }

    Ok(ChunkedData { chunks, stats })
}

impl BundleViewer {
    pub fn init_with_point(
        filepath: PathBuf,
        preprocess: PreprocessParams,
        process: ProcessParams,
        post_process: PostProcessParams,
    ) -> Self {
        let viewer = BundleViewer {
            point: Arc::new(Mutex::new(None)),
            meta: Arc::new(Mutex::new(None)),
            preprocess,
            process,
            post_process,
            limit_ms: 100,
            data: Arc::new(Mutex::new(None)),
            current_chunk: 0,
            error: Arc::new(Mutex::new(None)),
        };

        let point = Arc::clone(&viewer.point);
        let meta = Arc::clone(&viewer.meta);
        let data = Arc::clone(&viewer.data);
        let error = Arc::clone(&viewer.error);
        let limit = Time::new::<millisecond>(viewer.limit_ms as f64);
        let process = viewer.process.to_owned();
        let preprocess = viewer.preprocess.to_owned();
        let post_process = viewer.post_process.to_owned();

        spawn(async move {
            match load_point(&filepath).await {
                Ok(point_local) => *point.lock() = Some(point_local),
                // Битый файл — не паника: банер ошибки вместо графика.
                Err(err) => {
                    *error.lock() = Some(err.to_string());
                    return;
                }
            }

            // Err меты (файл исчез, битый заголовок) — в банер ошибки, как и load_point.
            let meta_local = match load_meta(&filepath).await {
                Ok(meta_local) => meta_local,
                Err(err) => {
                    *error.lock() = Some(err.to_string());
                    return;
                }
            };
            *meta.lock() = meta_local;

            BundleViewer::recalculate_chunks(
                meta,
                point,
                data,
                error,
                preprocess,
                process,
                post_process,
                limit,
            )
            .await;
        });

        viewer
    }

    #[allow(clippy::too_many_arguments)]
    async fn recalculate_chunks(
        meta: Arc<Mutex<Option<NumassMeta>>>,
        point: Arc<Mutex<Option<rsb_event::Point>>>,
        data: Arc<Mutex<Option<ChunkedData<Chunk>>>>,
        error: Arc<Mutex<Option<String>>>,
        preprocess: PreprocessParams,
        process: ProcessParams,
        post_process: PostProcessParams,
        limit: Time,
    ) {
        *data.lock() = None;
        *error.lock() = None;

        // Guard не Send; клон (как и раньше) делаем до await'а.
        let point = point.lock().clone();
        if let Some(point) = &point {
            let meta = meta.lock().clone();
            match point_to_chunks(
                meta,
                point.clone(),
                preprocess,
                process,
                post_process,
                limit,
            )
            .await
            {
                Ok(chunked) => *data.lock() = Some(chunked),
                // Скриптовый шаг и т.п. — банер в UI, программа не падает.
                Err(err) => *error.lock() = Some(err.to_string()),
            }
        }
    }
}

// TODO: add visualization for resets, overflows
impl eframe::App for BundleViewer {
    #[allow(unused_variables)]
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.set_visuals(Visuals::dark());

        eframe::egui::Panel::left("parameters").show(ui, |ui| {
            eframe::egui::Panel::bottom("version").show(ui, |ui| {
                crate::version_label(ui);
            });

            self.preprocess = self.preprocess.input(ui, &ctx);

            ui.separator();

            self.process = self.process.input(ui, &ctx);

            ui.separator();

            self.post_process = self.post_process.input(ui, &ctx);

            ui.separator();

            ui.add(egui::Slider::new(&mut self.limit_ms, 1..=1000).text("bin size (ms)"));

            if ui.button("apply").clicked() {
                self.current_chunk = 0; // Reset to the first chunk when applying changes.

                let meta = Arc::clone(&self.meta);
                let point = Arc::clone(&self.point);
                let data = Arc::clone(&self.data);
                let error = Arc::clone(&self.error);
                let limit = Time::new::<millisecond>(self.limit_ms as f64);
                let process = self.process.to_owned();
                let preprocess = self.preprocess.to_owned();
                let post_process = self.post_process.to_owned();

                spawn(async move {
                    BundleViewer::recalculate_chunks(
                        meta,
                        point,
                        data,
                        error,
                        preprocess,
                        process,
                        post_process,
                        limit,
                    )
                    .await;
                });
            }
        });

        egui::CentralPanel::default().show(ui, |ui| {
            // Ошибка пайплайна — банер над графиком.
            if let Some(error) = &*self.error.lock() {
                ui.label(
                    egui::RichText::new(error)
                        .small()
                        .monospace()
                        .color(ui.visuals().error_fg_color),
                );
                ui.add_space(4.0);
            }

            if let Some(data) = &*self.data.lock() {
                let chunks = &data.chunks;
                // Ширина слайдера в points канвы (см. filtered_viewer):
                // `window.inner_width()` в wasm — CSS-пиксели окна, а не
                // points egui, из-за чего слайдер мог уезжать за правый край.
                let width = ctx.viewport_rect().width();

                ui.style_mut().spacing.slider_width = width - 450.0;

                let mut slider_resp = None;
                ui.horizontal(|ui| {
                    // Слайдер листает чанки: показываем время начала чанка, а не его номер.
                    let chunk_len = Time::new::<millisecond>(self.limit_ms as f64);
                    slider_resp = Some(
                        ui.add(
                            egui::Slider::new(&mut self.current_chunk, 0..=chunks.len() - 1)
                                .custom_formatter(move |value, _| format_time(chunk_len * value))
                                .step_by(1.0),
                        ),
                    );
                    if ui.button("<").clicked() && self.current_chunk > 0 {
                        self.current_chunk -= 1;
                    }
                    if ui.button(">").clicked() && self.current_chunk < chunks.len() - 1 {
                        self.current_chunk += 1;
                    }
                });

                if let Some(label) = data.stats.label("event") {
                    ui.weak(label);
                }

                let amplitude_label = if self.process.convert_to_kev {
                    "Amplitude, keV"
                } else {
                    "Amplitude, ADC"
                };

                let plot_response = egui_plot::Plot::new("waveforms")
                    .legend(Legend::default())
                    .x_axis_label("Time")
                    .y_axis_label(amplitude_label)
                    .x_axis_formatter(|mark, _| format_time(nanoseconds(mark.value)))
                    .label_formatter(waveform_hover_label)
                    .show(ui, |plot_ui| {
                        let mut channel_points = BTreeMap::new();

                        for (ch_num, offset, amp) in chunks[self.current_chunk].clone() {
                            channel_points
                                .entry(ch_num)
                                .or_insert(vec![])
                                .push([offset.get::<nanosecond>(), amp as f64]);
                        }

                        for (ch_num, points) in channel_points {
                            plot_ui.points(
                                Points::new(format!("ch #{}", ch_num + 1), points)
                                    .color(color_for_index((ch_num) as usize))
                                    .radius(3.0_f32),
                            )
                        }
                    });

                // Стрелки листания — только при наведении на график или слайдер
                // позиции (см. crate::arrow_nav_on_hover).
                if let Some(slider) = &slider_resp
                    && let Some(dir) =
                        crate::arrow_nav_on_hover(ui, slider, &plot_response.response)
                {
                    match dir {
                        crate::ArrowNav::Prev => {
                            if self.current_chunk > 0 {
                                self.current_chunk -= 1;
                            }
                        }
                        crate::ArrowNav::Next => {
                            if self.current_chunk + 1 < chunks.len() {
                                self.current_chunk += 1;
                            }
                        }
                    }
                }
            } else {
                ui.spinner();
            }
        });
    }
}
