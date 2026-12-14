use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::ChunkedData;
use crate::legend::{ChannelLabels, LegendHidden};
use egui::mutex::Mutex;
use egui_plot::GridMark;
use numass_processing::{
    error::NumassError,
    numass::{NumassMeta, protos::rsb_event},
    prepare::{PreparedPoint, chunk_index, prepare_point},
    preprocess::{PreprocessParams, TimestampParams},
    storage::{load_meta, load_point},
    types::{RawWaveform, Time, millisecond, nanoseconds, time_ns},
    utils::{EguiLine, color_for_index, format_time, timeline_bound, waveform_hover_label},
};

#[cfg(not(target_arch = "wasm32"))]
use tokio::spawn;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local as spawn;

#[derive(Debug, Clone)]
enum AppState {
    Initializing,
    FirstLoad,
    Interactive,
}

type Chunk = Vec<(u8, Time, RawWaveform)>;

pub struct PointViewer {
    filepath: PathBuf,
    /// Для waveform-вьювера важна только настройка `timestamps`:
    /// waveform-шаги здесь не применяются.
    preprocess: PreprocessParams,
    data: Arc<Mutex<Option<ChunkedData<Chunk>>>>,
    current_chunk: usize,
    state: Arc<Mutex<AppState>>,
    /// Ошибка загрузки/парсинга/подготовки точки: показывается вместо spinner.
    error: Arc<Mutex<Option<String>>>,
    /// Номер загрузки: ответ устаревшей перезагрузки не перезаписывает новую.
    generation: Arc<Mutex<u64>>,
    /// Скрытые в легенде записи: переживают смену чанка, даже если канала
    /// в новом кадре нет.
    legend_hidden: LegendHidden,
}

/// Раскладывает подготовленные кадры по чанкам длиной `limit`.
///
/// Время кадров нормализует [`prepare_point`]: acquisition-сдвиг и сегментный
/// ремонт применяются один раз на точку. С `repair = false` точка остаётся
/// сырой: кадры за физической границей (`acquisition + 1 s`) не рисуются и
/// попадают в `stats.dropped`, чтобы мусорный таймстамп не раздувал чанки.
fn point_to_chunks(
    meta: Option<&NumassMeta>,
    point: rsb_event::Point,
    limit: Time,
    timestamps: TimestampParams,
) -> Result<ChunkedData<Chunk>, NumassError> {
    let limit_ns = time_ns(limit);
    let bound = (!timestamps.repair).then(|| timeline_bound(meta)).flatten();
    let PreparedPoint { point, mut stats } = prepare_point(meta, point, timestamps)?;

    let mut chunks = vec![vec![]];

    for channel in &point.channels {
        for block in &channel.blocks {
            for frame in &block.frames {
                if bound.is_some_and(|bound| frame.time > bound) {
                    stats.dropped += 1;
                    continue;
                }

                let chunk_num = chunk_index(frame.time, limit_ns)?;
                while chunks.len() <= chunk_num {
                    chunks.push(vec![])
                }

                chunks[chunk_num].push((
                    channel.id as u8,
                    nanoseconds((frame.time % limit_ns) as f64),
                    RawWaveform::from(frame),
                ));
            }
        }
    }

    Ok(ChunkedData { chunks, stats })
}

/// Ближайший непустой чанк перед `current` (не включая его).
/// Если непустых чанков перед ним нет, возвращает `current`.
fn prev_non_empty_chunk(chunks: &[Chunk], current: usize) -> usize {
    chunks[..current]
        .iter()
        .rposition(|chunk| !chunk.is_empty())
        .unwrap_or(current)
}

/// Ближайший непустой чанк после `current` (не включая его).
/// Если непустых чанков после него нет, возвращает `current`.
fn next_non_empty_chunk(chunks: &[Chunk], current: usize) -> usize {
    chunks[current + 1..]
        .iter()
        .position(|chunk| !chunk.is_empty())
        .map_or(current, |index| index + current + 1)
}

impl PointViewer {
    pub fn init_with_point(filepath: PathBuf, preprocess: PreprocessParams) -> Self {
        let mut viewer = PointViewer {
            filepath,
            preprocess,
            data: Arc::new(Mutex::new(None)),
            current_chunk: 0,
            state: Arc::new(Mutex::new(AppState::Initializing)),
            error: Arc::new(Mutex::new(None)),
            generation: Arc::new(Mutex::new(0)),
            legend_hidden: LegendHidden::default(),
        };
        viewer.reload();
        viewer
    }

    /// Перечитывает точку с текущими настройками `timestamps`.
    fn reload(&mut self) {
        *self.data.lock() = None;
        *self.error.lock() = None;
        self.current_chunk = 0;
        *self.state.lock() = AppState::Initializing;

        let generation = {
            let mut counter = self.generation.lock();
            *counter += 1;
            *counter
        };

        let filepath = self.filepath.clone();
        let timestamps = self.preprocess.timestamps;
        let data = Arc::clone(&self.data);
        let state = Arc::clone(&self.state);
        let error = Arc::clone(&self.error);
        let counter = Arc::clone(&self.generation);

        spawn(async move {
            let chunked = load_point_and_chunks(&filepath, timestamps).await;
            // Более новая перезагрузка уже стартовала: этот ответ устарел.
            if *counter.lock() != generation {
                return;
            }
            match chunked {
                Ok(chunked) => *data.lock() = Some(chunked),
                Err(err) => *error.lock() = Some(err.to_string()),
            }
            *state.lock() = AppState::FirstLoad;
        });
    }
}

async fn load_point_and_chunks(
    filepath: &Path,
    timestamps: TimestampParams,
) -> Result<ChunkedData<Chunk>, NumassError> {
    let point = load_point(filepath).await?;
    let meta = load_meta(filepath).await?;
    point_to_chunks(
        meta.as_ref(),
        point,
        Time::new::<millisecond>(1.0),
        timestamps,
    )
}

impl eframe::App for PointViewer {
    #[allow(unused_variables)]
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::set_theme(&ctx);

        // Настройка видна и при ошибке подготовки: ею же выключается ремонт
        // для файлов без метаданных.
        egui::Panel::top("controls").show(ui, |ui| {
            let timestamps = self.preprocess.timestamps.input_row(ui);
            if timestamps != self.preprocess.timestamps {
                self.preprocess.timestamps = timestamps;
                self.reload();
            }
        });

        let state = self.state.lock().clone();

        match state {
            AppState::Initializing => {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.spinner();
                });
            }
            AppState::FirstLoad => {
                *self.state.lock() = AppState::Interactive;
            }
            AppState::Interactive => {
                // Ошибка загрузки/парсинга точки — сообщение вместо данных,
                // вьюер не падает.
                if let Some(error) = &*self.error.lock() {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(error)
                                .monospace()
                                .color(ui.visuals().error_fg_color),
                        );
                    });
                } else if let Some(data) = self.data.lock().as_ref() {
                    let chunks = &data.chunks;

                    egui::Panel::bottom("version").show(ui, |ui| {
                        crate::version_label(ui);
                    });

                    egui::CentralPanel::default().show(ui, |ui| {
                        // Ширина слайдера в points канвы (см. filtered_viewer):
                        // `window.inner_width()` в wasm — CSS-пиксели окна, а не
                        // points egui, из-за чего слайдер мог уезжать за правый край.
                        let width = ctx.viewport_rect().width();

                        ui.style_mut().spacing.slider_width = width - 150.0;

                        let mut slider_resp = None;
                        ui.horizontal(|ui| {
                            // чанки по 1 мс: показываем время начала чанка, а не номер
                            slider_resp = Some(
                                ui.add(
                                    egui::Slider::new(
                                        &mut self.current_chunk,
                                        0..=chunks.len() - 1,
                                    )
                                    .custom_formatter(|value, _| {
                                        format_time(Time::new::<millisecond>(value))
                                    })
                                    .step_by(1.0),
                                ),
                            );
                            if ui.button("<").clicked() {
                                self.current_chunk =
                                    prev_non_empty_chunk(chunks, self.current_chunk);
                            }
                            if ui.button(">").clicked() {
                                self.current_chunk =
                                    next_non_empty_chunk(chunks, self.current_chunk);
                            }
                        });

                        if let Some(label) = data.stats.label("frame") {
                            ui.weak(label);
                        }

                        let plot_id = crate::legend::plot_id("waveforms");
                        let mut labels = ChannelLabels::default();

                        let plot_response = egui_plot::Plot::new("waveforms")
                            .id(plot_id)
                            .legend(self.legend_hidden.legend())
                            .x_axis_label("Time")
                            .y_axis_label("Amplitude, ADC")
                            .x_axis_formatter(|GridMark { value, .. }, _| {
                                format_time(nanoseconds(value))
                            })
                            .label_formatter(waveform_hover_label)
                            .show(ui, |plot_ui| {
                                for (ch_num, offset, waveform) in &chunks[self.current_chunk] {
                                    waveform.to_egui_line(*offset).draw_egui(
                                        plot_ui,
                                        Some(labels.label(*ch_num)),
                                        Some(color_for_index((*ch_num).into())),
                                        None,
                                        None,
                                    );
                                }
                            });

                        self.legend_hidden.update(ui.ctx(), plot_id, labels.names());

                        // Стрелки листания — только при наведении на график или
                        // слайдер позиции; прыжок — к ближайшему непустому чанку.
                        if let Some(slider) = &slider_resp
                            && let Some(dir) =
                                crate::arrow_nav_on_hover(ui, slider, &plot_response.response)
                        {
                            match dir {
                                crate::ArrowNav::Prev => {
                                    self.current_chunk =
                                        prev_non_empty_chunk(chunks, self.current_chunk);
                                }
                                crate::ArrowNav::Next => {
                                    self.current_chunk =
                                        next_non_empty_chunk(chunks, self.current_chunk);
                                }
                            }
                        }
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use numass_processing::numass::{NumassMeta, Reply, ReplyStatus};

    /// Точка из заданных каналов; кадр — два отсчёта.
    fn point_with_channels(channels: &[&[u64]]) -> rsb_event::Point {
        use rsb_event::point::{
            Channel,
            channel::{Block, block::Frame},
        };

        rsb_event::Point {
            channels: channels
                .iter()
                .enumerate()
                .map(|(id, times)| Channel {
                    id: id as u64 + 1,
                    blocks: vec![Block {
                        time: 0,
                        frames: times
                            .iter()
                            .map(|&time| Frame {
                                time,
                                data: vec![0, 0],
                                ..Default::default()
                            })
                            .collect(),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    /// Точка с одним каналом и кадрами с данными таймстампами (нс).
    fn point_with_times(times: &[u64]) -> rsb_event::Point {
        point_with_channels(&[times])
    }

    fn meta() -> Option<NumassMeta> {
        let start_time = chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc();
        Some(NumassMeta::Reply(Reply::AcquirePoint {
            acquisition_time: 30.0,
            start_time,
            end_time: start_time,
            external_meta: None,
            config: None,
            zero_suppression: None,
            status: ReplyStatus::Ok,
        }))
    }

    /// Мусорный таймстамп, который correct_frame_time не исправляет:
    /// порог исправления — 0xf000_0000_0000_0000, эта константа ниже.
    const GARBAGE_TIME: u64 = 0x8000_0000_0000_0000;

    #[test]
    fn garbage_timestamps_are_repaired_not_dropped() {
        // Раньше кадр с таким таймстампом поднимал chunk_num до ~10^13
        // (capacity overflow на wasm32), а первый фикс отбрасывал его совсем.
        let point = point_with_channels(&[
            &[
                0,
                1_500_000,
                // 2024-подобный сдвиг: тот же модулярный сдвиг, что 2026_10
                0xffff_fff9_03da_0000 + 2_500_000,
            ],
            // неизвестная — «ремонтируется» сегментом, кадр рисуем
            &[GARBAGE_TIME],
        ]);
        let data = point_to_chunks(
            meta().as_ref(),
            point,
            Time::new::<millisecond>(1.0),
            TimestampParams::default(),
        )
        .unwrap();

        // все 4 кадра нарисованы; сломанные встали сразу за валидной шкалой
        assert_eq!(data.chunks.len(), 3);
        assert_eq!(data.chunks.iter().map(Vec::len).sum::<usize>(), 4);
        assert_eq!(data.chunks[2].len(), 2);
        assert_eq!(data.stats.dropped, 0);
        // один кадр восстановлен acquisition-сдвигом, второй — сегментом
        assert_eq!(data.stats.repaired, 2);
        assert!(data.stats.shifts_ns.contains(&30_000_000_000));
    }

    #[test]
    fn each_broken_segment_gets_its_own_anchor() {
        const GARBAGE_TIME_2: u64 = 0xc000_0000_0000_0000;
        let point = point_with_channels(&[
            &[0, 1_000_000],
            &[GARBAGE_TIME, GARBAGE_TIME + 500_000],
            &[GARBAGE_TIME_2, GARBAGE_TIME_2 + 500_000],
        ]);
        let data = point_to_chunks(
            meta().as_ref(),
            point,
            Time::new::<millisecond>(1.0),
            TimestampParams::default(),
        )
        .unwrap();

        // оба сегмента сбоя нарисованы, каждый — за концом предыдущей шкалы
        assert_eq!(data.chunks.len(), 3);
        assert_eq!(data.chunks.iter().map(Vec::len).sum::<usize>(), 6);
        assert_eq!(data.stats.dropped, 0);
        assert_eq!(data.stats.repaired, 4);
        // поправка своя у каждого сегмента
        assert_eq!(
            data.stats.shifts_ns,
            [GARBAGE_TIME - 1_000_000, GARBAGE_TIME_2 - 1_500_000]
        );
    }

    #[test]
    fn unrecoverable_frames_are_counted() {
        // сегмент сбоя «дрейфует» шагами меньше bound (31 с), но суммарный
        // сдвиг хвоста (40 с) его превышает: хвост — мусор внутри сегмента
        let point = point_with_channels(&[
            &[0, 1_000_000],
            &[
                GARBAGE_TIME,
                GARBAGE_TIME + 20_000_000_000,
                GARBAGE_TIME + 40_000_000_000,
            ],
        ]);
        let data = point_to_chunks(
            meta().as_ref(),
            point,
            Time::new::<millisecond>(1.0),
            TimestampParams::default(),
        )
        .unwrap();

        assert_eq!(data.stats.dropped, 1);
        assert_eq!(data.stats.repaired, 2);
        assert_eq!(data.stats.shifts_ns, [GARBAGE_TIME - 1_000_000]);
        assert_eq!(data.chunks.iter().map(Vec::len).sum::<usize>(), 4);
    }

    #[test]
    fn shifted_timestamps_are_normalized_to_first_frame() {
        // ко всем временам примешана неизвестная константа:
        // чанки идут от начала точки, кадры не теряются
        let data = point_to_chunks(
            meta().as_ref(),
            point_with_times(&[
                GARBAGE_TIME,
                GARBAGE_TIME + 500_000,
                GARBAGE_TIME + 1_500_000,
            ]),
            Time::new::<millisecond>(1.0),
            TimestampParams::default(),
        )
        .unwrap();

        assert_eq!(data.chunks.len(), 2);
        assert_eq!(data.chunks[0].len(), 2);
        assert_eq!(data.chunks[1].len(), 1);
        assert_eq!(data.stats.dropped, 0);
        // ничего не ломалось — сводка не показывается
        assert_eq!(data.stats.label("frame"), None);
    }

    #[test]
    fn waveform_points_preserve_signed_samples_and_chunk_offset() {
        let mut point = point_with_times(&[1_000_016]);
        point.channels[0].blocks[0].frames[0].data = vec![0xff, 0xff, 2, 0];
        let data = point_to_chunks(
            None,
            point,
            Time::new::<millisecond>(1.0),
            TimestampParams::empty(),
        )
        .unwrap();
        let (_, offset, waveform) = &data.chunks[1][0];
        let points = waveform.to_egui_line(*offset);
        assert_eq!(points.len(), 2);
        assert!((points[0][0] - 16.0).abs() < 1e-9);
        assert!((points[1][0] - 24.0).abs() < 1e-9);
        assert_eq!([points[0][1], points[1][1]], [-1.0, 2.0]);
    }

    #[test]
    fn empty_point_yields_single_empty_chunk() {
        let data = point_to_chunks(
            meta().as_ref(),
            rsb_event::Point::default(),
            Time::new::<millisecond>(1.0),
            TimestampParams::default(),
        )
        .unwrap();

        assert_eq!(data.chunks.len(), 1);
        assert!(data.chunks[0].is_empty());
        assert_eq!(data.stats.dropped, 0);
    }

    /// Явный opt-out: без метаданных ремонт не нужен, шкала как есть.
    #[test]
    fn repair_off_does_not_need_metadata() {
        let data = point_to_chunks(
            None,
            point_with_times(&[0, 8]),
            Time::new::<millisecond>(1.0),
            TimestampParams::empty(),
        )
        .unwrap();

        assert_eq!(data.chunks.len(), 1);
        assert_eq!(data.stats.dropped, 0);
        assert_eq!(data.stats.label("frame"), None);
    }

    /// Включённый ремонт без метаданных — ошибка данных, а не silent skip.
    #[test]
    fn repair_on_without_metadata_is_a_data_error() {
        let err = point_to_chunks(
            None,
            point_with_times(&[0]),
            Time::new::<millisecond>(1.0),
            TimestampParams::default(),
        )
        .err()
        .expect("metadata are required");

        assert!(err.to_string().contains("turn repair off"), "{err}");
    }

    /// Без ремонта сырой мусорный таймстамп отбрасывается по физической
    /// границе (acquisition + 1 s), а не раздувает чанки.
    #[test]
    fn broken_times_without_repair_are_not_allocated() {
        let data = point_to_chunks(
            meta().as_ref(),
            point_with_times(&[0, GARBAGE_TIME]),
            Time::new::<millisecond>(1.0),
            TimestampParams::empty(),
        )
        .unwrap();

        assert_eq!(data.chunks.len(), 1);
        assert_eq!(data.chunks[0].len(), 1);
        assert_eq!(data.stats.dropped, 1);
    }

    /// Чанк с одним кадром, если `non_empty`, иначе пустой.
    fn make_chunks(mask: &[bool]) -> Vec<Chunk> {
        mask.iter()
            .map(|&non_empty| {
                if non_empty {
                    vec![(0, nanoseconds(0.0), RawWaveform(vec![0]))]
                } else {
                    vec![]
                }
            })
            .collect()
    }

    #[test]
    fn next_skips_empty_chunks() {
        let chunks = make_chunks(&[true, false, false, true, false]);
        assert_eq!(next_non_empty_chunk(&chunks, 0), 3);
        assert_eq!(next_non_empty_chunk(&chunks, 1), 3);
        assert_eq!(next_non_empty_chunk(&chunks, 3), 3);
        assert_eq!(next_non_empty_chunk(&chunks, 4), 4);
    }

    #[test]
    fn prev_skips_empty_chunks() {
        let chunks = make_chunks(&[false, true, false, false, true]);
        assert_eq!(prev_non_empty_chunk(&chunks, 4), 1);
        assert_eq!(prev_non_empty_chunk(&chunks, 3), 1);
        assert_eq!(prev_non_empty_chunk(&chunks, 1), 1);
        assert_eq!(prev_non_empty_chunk(&chunks, 0), 0);
    }

    #[test]
    fn stays_when_no_non_empty_neighbor() {
        let chunks = make_chunks(&[false, false, false]);
        assert_eq!(next_non_empty_chunk(&chunks, 1), 1);
        assert_eq!(prev_non_empty_chunk(&chunks, 1), 1);

        let single = make_chunks(&[false]);
        assert_eq!(next_non_empty_chunk(&single, 0), 0);
        assert_eq!(prev_non_empty_chunk(&single, 0), 0);
    }
}
