use std::{collections::BTreeMap, mem, ops::Range, path::PathBuf, sync::Arc};

use egui::mutex::Mutex;
use egui_plot::Legend;

use numass_processing::{
    debug_egui::draw_egui,
    debug_trace::{DebugTrace, trace_processed_frame, trace_raw_frame},
    numass::protos::rsb_event,
    postprocess::{PostProcessParams, post_process_frame},
    prepare::prepare_point,
    preprocess::{
        PreprocessParams, PreprocessStep, ProcessedFrame, ProcessedPoint, apply_frame_traced,
        extract_waveforms, frame_to_waveform,
    },
    process::{ProcessParams, convert_to_kev, detect_frame, extract_frame},
    storage::{load_meta, load_point},
    types::{FrameEvent, NumassFrameFast, NumassWaveformsFast, nanoseconds},
    utils::{format_time, waveform_hover_label},
    widgets::{HISTOGRAM_MAX, HISTOGRAM_MIN, UserInput},
};

#[cfg(not(target_arch = "wasm32"))]
use tokio::spawn;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local as spawn;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
extern "C" {
    fn download(filename: &str, text: &str);
}

pub struct FilteredViewer {
    preprocess_params: PreprocessParams,
    process: ProcessParams,
    postprocess: PostProcessParams,
    range: Range<f32>,
    /// Точка принадлежит вьюеру: вейформы заимствуются из неё на время
    /// операций (вместо утечки через `Box::leak`). Аc — чтобы задача
    /// репроцесса (wasm: это worker, выполняющий Lua) читала точку без копии.
    point: Arc<rsb_event::Point>,
    /// Результат предобработки; пишется задачей репроцесса, читается ui.
    processed: Arc<Mutex<ProcessedPoint>>,
    raw_hidden_seeded: bool,
    /// Времена кадров с событиями в `range` (триггеры): стрелки листают по ним.
    indexes: Arc<Mutex<Option<Vec<u64>>>>,
    /// Все времена кадров точки, отсортированы: отображаемый список в режиме
    /// «все кадры». Стрелки при этом всё равно прыгают по `indexes`.
    all_frames: Vec<u64>,
    /// Режим отрисовки всех кадров, а не только кадров с событиями.
    /// Выключен по умолчанию, чтобы не менять привычный UX.
    show_all_frames: bool,
    current: usize,
    /// Ошибка пайплайна (скрипт/данные): рисуется банером вместо графика,
    /// снимается успешным reapply.
    error: Arc<Mutex<Option<String>>>,
    /// Пока идёт reapply, повторные клики по кнопке игнорируются.
    reapply_triggers_running: Arc<Mutex<bool>>,
    /// Строки stdout следа, уже отданные в консоль.
    trace_console: TraceConsole,
    /// След открытого кадра. Хранится один: смена кадра или шагов сбрасывает его.
    /// Пока воркер считает кадр, график — индикатор загрузки.
    /// Натив считает кадр сразу, слот ему не нужен.
    #[cfg(target_arch = "wasm32")]
    open: Arc<Mutex<OpenSlot>>,
}

/// Прогон одного открытого кадра со следом скрипта. Только wasm: там скрипт
/// считается в воркере, и ответ приходит позже отрисовки.
#[cfg(target_arch = "wasm32")]
struct OpenSlot {
    /// Время кадра и шаги, для которых запущен или уже готов прогон.
    key: Option<(u64, Vec<PreprocessStep>)>,
    /// Растёт при каждом новом запросе: ответ на старый запрос отбрасывается.
    generation: u64,
    pending: bool,
    ready: Option<Result<(ProcessedFrame, DebugTrace), String>>,
}

/// Вывод строк [`DebugTrace::stdout`] в консоль процесса: натив — stdout,
/// wasm — консоль браузера.
///
/// След открытого кадра пересобирается на каждый кадр отрисовки, поэтому
/// строки печатаются один раз при смене кадра или шагов: иначе сообщение
/// скрипта уходило бы в консоль на каждый repaint.
struct TraceConsole {
    /// Кадр и шаги, для которых строки уже напечатаны.
    printed_for: Mutex<Option<(u64, Vec<PreprocessStep>)>>,
}

impl Default for TraceConsole {
    fn default() -> Self {
        Self {
            printed_for: Mutex::new(None),
        }
    }
}

impl TraceConsole {
    /// Печатает строки следа, если с прошлого вызова сменился кадр или шаги.
    fn flush(&self, time: u64, steps: &[PreprocessStep], trace: &DebugTrace) {
        self.flush_to(time, steps, trace, crate::print_trace_log);
    }

    /// То же с подменяемым выводом: тесту нужен `flush` без печати.
    fn flush_to(
        &self,
        time: u64,
        steps: &[PreprocessStep],
        trace: &DebugTrace,
        mut print: impl FnMut(&str),
    ) {
        let mut printed_for = self.printed_for.lock();
        if let Some((printed_time, printed_steps)) = printed_for.as_ref()
            && *printed_time == time
            && printed_steps.as_slice() == steps
        {
            return;
        }
        *printed_for = Some((time, steps.to_vec()));

        for log in trace.stdout.iter().flatten() {
            print(&crate::trace_log_line(log));
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl Default for OpenSlot {
    fn default() -> Self {
        Self {
            key: None,
            generation: 0,
            pending: false,
            ready: None,
        }
    }
}

impl FilteredViewer {
    /// Вьюер с банером ошибки и пустыми данными: загрузка или подготовка точки не удались.
    fn with_error(
        preprocess_params: PreprocessParams,
        process: ProcessParams,
        postprocess: PostProcessParams,
        range: Range<f32>,
        error: String,
    ) -> Self {
        Self {
            preprocess_params,
            process,
            postprocess,
            range,
            point: Arc::new(rsb_event::Point::default()),
            processed: Arc::new(Mutex::new(ProcessedPoint::default())),
            raw_hidden_seeded: false,
            indexes: Arc::new(Mutex::new(None)),
            all_frames: Vec::new(),
            show_all_frames: false,
            current: 0,
            error: Arc::new(Mutex::new(Some(error))),
            reapply_triggers_running: Arc::new(Mutex::new(false)),
            trace_console: TraceConsole::default(),
            #[cfg(target_arch = "wasm32")]
            open: Arc::new(Mutex::new(OpenSlot::default())),
        }
    }

    pub async fn init_with_point(
        filepath: PathBuf,
        preprocess_params: PreprocessParams,
        process: ProcessParams,
        postprocess: PostProcessParams,
        range: Range<f32>,
    ) -> Self {
        // Битый файл — не паника: вьюер открывается с банером ошибки.
        let point = match load_point(&filepath).await {
            Ok(point) => point,
            Err(err) => {
                return Self::with_error(
                    preprocess_params,
                    process,
                    postprocess,
                    range,
                    err.to_string(),
                );
            }
        };

        // Ремонт таймстампов — до waveform extraction; метаданные нужны
        // для acquisition time, без них режим явно выключается в UI.
        let meta = match load_meta(&filepath).await {
            Ok(meta) => meta,
            Err(err) => {
                return Self::with_error(
                    preprocess_params,
                    process,
                    postprocess,
                    range,
                    err.to_string(),
                );
            }
        };
        let point = match prepare_point(meta.as_ref(), point, preprocess_params.timestamps) {
            Ok(prepared) => Arc::new(prepared.point),
            Err(err) => {
                return Self::with_error(
                    preprocess_params,
                    process,
                    postprocess,
                    range,
                    err.to_string(),
                );
            }
        };

        let all_frames: Vec<u64> = extract_waveforms(&point).keys().copied().collect();

        let viewer = Self {
            preprocess_params,
            process,
            postprocess,
            range,
            point,
            processed: Arc::new(Mutex::new(ProcessedPoint::default())),
            raw_hidden_seeded: false,
            indexes: Arc::new(Mutex::new(None)),
            all_frames,
            show_all_frames: false,
            current: 0,
            error: Arc::new(Mutex::new(None)),
            reapply_triggers_running: Arc::new(Mutex::new(false)),
            trace_console: TraceConsole::default(),
            #[cfg(target_arch = "wasm32")]
            open: Arc::new(Mutex::new(OpenSlot::default())),
        };

        // Первый прогон здесь и синхронизован await'ом: вьюер появится после
        // полной загрузки, одинаково на обеих платформах.
        FilteredViewer::reapply_triggers_task(
            Arc::clone(&viewer.point),
            viewer.preprocess_params.steps.clone(),
            viewer.process.clone(),
            viewer.postprocess.clone(),
            viewer.range.clone(),
            Arc::clone(&viewer.processed),
            Arc::clone(&viewer.indexes),
            Arc::clone(&viewer.error),
            Arc::clone(&viewer.reapply_triggers_running),
            None,
        )
        .await;

        viewer
    }

    /// Кнопка reapply triggers: перезапуск пайплайна в фоне.
    fn reapply_triggers(&mut self, ctx: eframe::egui::Context) {
        {
            let mut running = self.reapply_triggers_running.lock();
            if *running {
                return;
            }
            *running = true;
        }

        spawn(Self::reapply_triggers_task(
            Arc::clone(&self.point),
            self.preprocess_params.steps.clone(),
            self.process.clone(),
            self.postprocess.clone(),
            self.range.clone(),
            Arc::clone(&self.processed),
            Arc::clone(&self.indexes),
            Arc::clone(&self.error),
            Arc::clone(&self.reapply_triggers_running),
            Some(ctx),
        ));
    }

    /// Прогон пайплайна на переданных параметрах со записью в state вьюера.
    ///
    /// Одинаковый на обеих платформах: разница только в том, где исполняет
    /// скриптовый шаг `worker::apply_waveforms_borrowed` (native — локально,
    /// wasm — отдельный worker-модуль, Lua-throw не убивает интерфейс).
    #[allow(clippy::too_many_arguments)]
    async fn reapply_triggers_task(
        point: Arc<rsb_event::Point>,
        steps: Vec<PreprocessStep>,
        process: ProcessParams,
        postprocess: PostProcessParams,
        range: Range<f32>,
        processed_slot: Arc<Mutex<ProcessedPoint>>,
        indexes_slot: Arc<Mutex<Option<Vec<u64>>>>,
        error_slot: Arc<Mutex<Option<String>>>,
        running_slot: Arc<Mutex<bool>>,
        repaint: Option<eframe::egui::Context>,
    ) {
        // Старая копия уходит до нового просчёта. Иначе на wasm пик
        // (старый ProcessedPoint + новый) навсегда растит кучу: memory.grow
        // страницы не отдаёт. Индекс сбрасывается вместе с ней, чтобы ui
        // не рисовал кадр по ключу, которого уже нет.
        drop(mem::take(&mut *processed_slot.lock()));
        *indexes_slot.lock() = None;

        let waveforms = extract_waveforms(&point);

        let (processed, indexes, error) =
            match crate::worker::apply_waveforms_borrowed(&waveforms, &steps, None).await {
                Ok(processed) => {
                    match Self::matching_frames(
                        &processed,
                        &process,
                        &postprocess,
                        &range,
                        &waveforms,
                    ) {
                        Ok(indexes) => (processed, Some(indexes), None),
                        Err(err) => (processed, None, Some(err)),
                    }
                }
                Err(err) => (ProcessedPoint::default(), None, Some(err.to_string())),
            };

        *processed_slot.lock() = processed;
        *indexes_slot.lock() = indexes;
        *error_slot.lock() = error;
        *running_slot.lock() = false;

        if let Some(ctx) = repaint {
            ctx.request_repaint();
        }
    }

    /// Времена кадров, в которых есть хотя бы одно событие с амплитудой в `range`.
    fn matching_frames(
        processed: &ProcessedPoint,
        process: &ProcessParams,
        postprocess: &PostProcessParams,
        range: &Range<f32>,
        waveforms: &NumassWaveformsFast<'_>,
    ) -> Result<Vec<u64>, String> {
        let mut indexes = vec![];

        for (time, frame) in waveforms {
            let detection = detect_frame(frame, process.algorithm.reset_detection());
            let events = extract_frame(&processed[time], &detection, &process.algorithm, None)
                .and_then(|events| post_process_frame(events, postprocess, None))
                .map_err(|err| err.to_string())?;

            for (_, event) in events {
                if let FrameEvent::Event {
                    channel, amplitude, ..
                } = event
                {
                    let amplitude = if process.convert_to_kev {
                        convert_to_kev(amplitude, channel, &process.algorithm)
                            .map_err(|err| err.to_string())?
                    } else {
                        amplitude
                    };
                    if range.contains(&amplitude) {
                        indexes.push(*time);
                        break;
                    }
                }
            }
        }

        Ok(indexes)
    }

    /// Сырые вейвформы каналов кадра с данным временем (без копирования).
    fn frame_at(&self, time: u64) -> NumassFrameFast<'_> {
        let mut frame = BTreeMap::new();

        for channel in &self.point.channels {
            for block in &channel.blocks {
                for point_frame in &block.frames {
                    if point_frame.time == time {
                        frame.insert(channel.id as u8, frame_to_waveform(point_frame));
                    }
                }
            }
        }

        frame
    }

    /// Открытый кадр со следом скрипта.
    ///
    /// `Ok(None)` — воркер ещё считает, график заменяется индикатором загрузки.
    /// Натив считает кадр сразу: индикатора нет. wasm без скриптового шага тоже
    /// считает сразу — Lua-throw там нечему случиться.
    fn open_frame(
        &self,
        time: u64,
        ctx: &eframe::egui::Context,
    ) -> Result<Option<(ProcessedFrame, DebugTrace)>, String> {
        let steps = self.preprocess_params.steps.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = ctx;
            let frame = self.frame_at(time);
            let mut trace = DebugTrace::default();
            let processed = apply_frame_traced(&frame, &steps, Some(&mut trace))
                .map_err(|err| err.to_string())?;
            Ok(Some((processed, trace)))
        }

        #[cfg(target_arch = "wasm32")]
        {
            if !steps
                .iter()
                .any(|step| matches!(step, PreprocessStep::Script { .. }))
            {
                let frame = self.frame_at(time);
                let processed =
                    apply_frame_traced(&frame, &steps, None).map_err(|err| err.to_string())?;
                return Ok(Some((processed, DebugTrace::default())));
            }
            let mut slot = self.open.lock();
            if slot.key.as_ref() == Some(&(time, steps.clone())) {
                if let Some(ready) = slot.ready.clone() {
                    return ready.map(Some);
                }
                // Ответ на прошлый кадр пришёл после смены: запрос повторяется.
                if slot.pending {
                    return Ok(None);
                }
            }
            slot.generation += 1;
            let generation = slot.generation;
            slot.key = Some((time, steps.clone()));
            slot.ready = None;
            slot.pending = true;
            drop(slot);

            let frame = self
                .frame_at(time)
                .into_iter()
                .map(|(channel, samples)| (channel, samples.to_vec()))
                .collect();
            let open = Arc::clone(&self.open);
            let ctx = ctx.clone();
            spawn(async move {
                let reply = crate::worker::apply_open_frame(&frame, &steps).await;
                let mut slot = open.lock();
                slot.pending = false;
                // Кадр сменился, пока считали: этот ответ уже не нужен.
                if slot.generation == generation {
                    slot.ready = Some(reply.map_err(|err| err.to_string()));
                    ctx.request_repaint();
                }
            });
            Ok(None)
        }
    }

    /// Что показать вместо графика открытого кадра.
    fn plot_of(&self, time: u64, ui: &mut eframe::egui::Ui) -> PlotOf {
        // След открытого кадра. Loading — воркер считает. Ошибка живёт один
        // кадр и рисуется на месте графика, не баннером над слайдером.
        let open = match self.open_frame(time, ui.ctx()) {
            Ok(open) => open,
            Err(err) => return PlotOf::Message(err),
        };
        let Some((processed, mut trace)) = open else {
            return PlotOf::Loading;
        };
        let traced = self.trace_open_frame(time, &processed, &mut trace);
        // Строки следа печатаются и при ошибке пайплайна: скрипт уже отработал,
        // и его сообщения — часть диагностики.
        self.trace_console
            .flush(time, &self.preprocess_params.steps, &trace);
        if let Err(err) = traced {
            return PlotOf::Message(err);
        }
        PlotOf::Ready(trace)
    }

    /// Собирает след открытого кадра. Ошибка — текст на месте графика,
    /// не баннер: при ошибке рисовать нечего, а после исправления текст уходит сам.
    fn trace_open_frame(
        &self,
        time: u64,
        processed: &ProcessedFrame,
        trace: &mut DebugTrace,
    ) -> Result<(), String> {
        let frame = self.frame_at(time);

        trace_raw_frame(&frame, trace);
        trace_processed_frame(processed, trace);

        let detection = detect_frame(&frame, self.process.algorithm.reset_detection());
        let mut events = extract_frame(processed, &detection, &self.process.algorithm, Some(trace))
            .and_then(|events| post_process_frame(events, &self.postprocess, Some(trace)))
            .map_err(|err| err.to_string())?;

        if self.process.convert_to_kev {
            for (_, event) in &mut events {
                if let FrameEvent::Event {
                    channel: ch_id,
                    amplitude,
                    ..
                } = event
                {
                    *amplitude = convert_to_kev(*amplitude, *ch_id, &self.process.algorithm)
                        .map_err(|err| err.to_string())?;
                }
            }
        }
        Ok(())
    }

    /// Отображаемый список кадров: все кадры в режиме «все кадры»,
    /// иначе только кадры с событиями (триггеры).
    fn displayed_frames(&self) -> Vec<u64> {
        if self.show_all_frames {
            self.all_frames.clone()
        } else {
            self.indexes.lock().clone().unwrap_or_default()
        }
    }

    /// Позицию `current` переставляет на следующий (вперёд) или предыдущий
    /// (назад) кадр с событием относительно текущего отображаемого кадра.
    /// В режиме «все кадры» слайдер ходит по всем кадрам, а стрелки —
    /// только по триггерам.
    fn step_to_triggers(&mut self, forward: bool) {
        let indexes = match self.indexes.lock().as_ref() {
            Some(indexes) if !indexes.is_empty() => indexes.clone(),
            _ => return,
        };
        let displayed = self.displayed_frames();
        if displayed.is_empty() || self.current >= displayed.len() {
            return;
        }
        let time = displayed[self.current];
        let target = if forward {
            indexes.iter().copied().find(|&t| t > time)
        } else {
            indexes.iter().copied().rev().find(|&t| t < time)
        };
        if let Some(target) = target
            && let Some(pos) = displayed.iter().position(|&t| t == target)
        {
            self.current = pos;
        }
    }

    fn inc(&mut self) {
        self.step_to_triggers(true);
    }

    fn dec(&mut self) {
        self.step_to_triggers(false);
    }
}

/// Состояние области графика открытого кадра.
enum PlotOf {
    /// Воркер ещё считает кадр.
    Loading,
    /// Ошибка пайплайна. Живёт один кадр: следующий удачный проход её не рисует.
    Message(String),
    /// След готов к отрисовке.
    Ready(DebugTrace),
}

/// Текст ошибки на месте графика. Моноширинный, как диагностика скрипта.
fn plot_message(ui: &mut eframe::egui::Ui, message: String) {
    ui.centered_and_justified(|ui| {
        ui.label(
            egui::RichText::new(message)
                .small()
                .monospace()
                .color(ui.visuals().error_fg_color),
        );
    });
}

impl eframe::App for FilteredViewer {
    #[allow(unused_variables)]
    fn ui(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::set_theme(&ctx);

        let reapply_running = *self.reapply_triggers_running.lock();
        let mut slider_resp: Option<egui::Response> = None;

        eframe::egui::Panel::left("parameters").show(ui, |ui| {
            eframe::egui::Panel::bottom("version").show(ui, |ui| {
                crate::version_label(ui);
            });

            self.preprocess_params = self.preprocess_params.input(ui, &ctx);

            ui.separator();

            self.process = self.process.input(ui, &ctx);

            ui.separator();

            self.postprocess = self.postprocess.input(ui, &ctx);

            ui.separator();
            let mut min = self.range.start;
            ui.add(egui::Slider::new(&mut min, HISTOGRAM_MIN..=HISTOGRAM_MAX).text("left"));
            let mut max = self.range.end;
            ui.add(egui::Slider::new(&mut max, HISTOGRAM_MIN..=HISTOGRAM_MAX).text("right"));
            self.range = min..max;

            ui.separator();
            ui.checkbox(&mut self.show_all_frames, "all frames");

            ui.separator();
            let apply_label = if reapply_running {
                "processing..."
            } else {
                "reapply triggers"
            };
            if ui.button(apply_label).clicked() {
                self.reapply_triggers(ctx.clone());
            }
        });

        // Ошибка пайплайна — верхняя панель: видна и в «No data»,
        // и при рисовании графика.
        if let Some(error) = self.error.lock().as_ref() {
            eframe::egui::Panel::top("pipeline-error").show(ui, |ui| {
                ui.label(
                    egui::RichText::new(error)
                        .small()
                        .monospace()
                        .color(ui.visuals().error_fg_color),
                );
            });
        }

        // Отображаемый список кадров: все кадры или только с событиями.
        // None у indexes — ещё не посчитано; показываем загрузку.
        let frames_loading = self.indexes.lock().is_none();
        let displayed = self.displayed_frames();
        if self.current >= displayed.len() {
            self.current = displayed.len().saturating_sub(1);
        }

        if frames_loading || displayed.is_empty() {
            eframe::egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    if reapply_running {
                        ui.spinner();
                    } else {
                        ui.label("No data to display");
                    }
                });
            });
        } else {
            eframe::egui::Panel::top("position").show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Ширина слайдера в тех же points, что реально доступны
                    // egui: в wasm `window.inner_width()` — это CSS-пиксели
                    // окна, а не размер канвы в points (они отличаются на
                    // devicePixelRatio/zoom), из-за чего слайдер мог уходить
                    // за правый край и ломать раскладку.
                    let width = ctx.viewport_rect().width();

                    ui.style_mut().spacing.slider_width = width - 450.0;

                    let len = displayed.len();
                    slider_resp = Some(ui.add(
                        eframe::egui::Slider::new(&mut self.current, 0..=len - 1).step_by(1.0),
                    ));
                    if ui.button("<").clicked() {
                        self.dec();
                    }
                    if ui.button(">").clicked() {
                        self.inc();
                    }

                    ui.label(format_time(nanoseconds(displayed[self.current] as f64)));
                })
            });

            eframe::egui::CentralPanel::default().show(ui, |ui| {
                let plot_response = {
                    let position = displayed[self.current];
                    // След открытого кадра. None — воркер считает, график
                    // заменяется индикатором загрузки. Ошибка живёт один кадр:
                    // на его месте, не в баннере над слайдером.
                    match self.plot_of(position, ui) {
                        PlotOf::Loading => {
                            ui.spinner();
                            None
                        }
                        PlotOf::Message(err) => {
                            plot_message(ui, err);
                            None
                        }
                        PlotOf::Ready(trace) => {
                            let legend = if self.raw_hidden_seeded {
                                Legend::default()
                            } else {
                                self.raw_hidden_seeded = true;
                                Legend::default().hidden_items(
                                    (0..7).map(|ch| egui::Id::new(format!("ch #{}", ch + 1))),
                                )
                            };
                            Some(
                                egui_plot::Plot::new("waveforms")
                                    .legend(legend)
                                    .x_axis_label("Time")
                                    .y_axis_label("Amplitude")
                                    .x_axis_formatter(|mark, _| {
                                        format_time(nanoseconds(mark.value))
                                    })
                                    .label_formatter(waveform_hover_label)
                                    .show(ui, |plot_ui| draw_egui(&trace, plot_ui)),
                            )
                        }
                    }
                };

                // Стрелки листания — только при наведении на слайдер позиции
                // или график (см. crate::arrow_nav_on_hover).
                if let (Some(slider), Some(response)) =
                    (slider_resp.as_ref(), plot_response.as_ref())
                    && let Some(dir) = crate::arrow_nav_on_hover(ui, slider, &response.response)
                {
                    match dir {
                        crate::ArrowNav::Prev => self.dec(),
                        crate::ArrowNav::Next => self.inc(),
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use numass_processing::preprocess::TimestampParams;

    /// След открытого кадра пересобирается на каждый кадр отрисовки: строки
    /// stdout печатаются один раз на кадр и шаги, а не на каждый repaint.
    #[test]
    fn trace_console_prints_once_per_frame_and_steps() {
        let console = TraceConsole::default();
        let steps = vec![PreprocessStep::Invert {}];
        let mut trace = DebugTrace::default();
        trace.log("overflow ch 2", Some("120".to_owned()));

        let mut printed = Vec::new();

        console.flush_to(5, &steps, &trace, |line| printed.push(line.to_owned()));
        console.flush_to(5, &steps, &trace, |line| printed.push(line.to_owned()));
        assert_eq!(printed, ["[120] overflow ch 2"]);

        // Смена кадра печатает строки заново: они относятся к другому кадру.
        console.flush_to(6, &steps, &trace, |line| printed.push(line.to_owned()));
        assert_eq!(printed.len(), 2);

        // Смена шагов — тоже новый прогон скрипта.
        console.flush_to(6, &[], &trace, |line| printed.push(line.to_owned()));
        assert_eq!(printed.len(), 3);
    }

    /// Конструктор вьюера без загрузки файла: только поля, нужные навигации.
    fn viewer_for_navigation(all_frames: Vec<u64>, triggers: Vec<u64>) -> FilteredViewer {
        FilteredViewer {
            preprocess_params: PreprocessParams {
                timestamps: TimestampParams::empty(),
                steps: vec![],
            },
            process: ProcessParams::default(),
            postprocess: PostProcessParams::default(),
            range: 0.0..1.0,
            point: Arc::new(rsb_event::Point::default()),
            processed: Arc::new(Mutex::new(ProcessedPoint::default())),
            raw_hidden_seeded: false,
            indexes: Arc::new(Mutex::new(Some(triggers))),
            all_frames,
            show_all_frames: true,
            current: 0,
            error: Arc::new(Mutex::new(None)),
            reapply_triggers_running: Arc::new(Mutex::new(false)),
            trace_console: TraceConsole::default(),
            #[cfg(target_arch = "wasm32")]
            open: Arc::new(Mutex::new(OpenSlot::default())),
        }
    }

    /// В режиме «все кадры» слайдер показывает все кадры, а стрелки прыгают
    /// только на кадры с событиями (триггеры).
    #[test]
    fn arrows_step_over_all_frames_to_next_trigger() {
        // Триггеры: 20 и 50; все кадры: 10, 20, 30, 40, 50.
        let mut viewer = viewer_for_navigation(vec![10, 20, 30, 40, 50], vec![20, 50]);

        // На кадре 10 (без события) вперёд — прыжок на 20, а не на 30.
        viewer.inc();
        assert_eq!(viewer.displayed_frames()[viewer.current], 20);

        // Со следующего триггера 20 вперёд — на 50.
        viewer.inc();
        assert_eq!(viewer.displayed_frames()[viewer.current], 50);

        // Дальше триггеров нет: позиция не меняется.
        viewer.inc();
        assert_eq!(viewer.displayed_frames()[viewer.current], 50);

        // Назад с 50 — на 20.
        viewer.dec();
        assert_eq!(viewer.displayed_frames()[viewer.current], 20);

        // Назад с первого триггера — некуда: остаёмся.
        viewer.dec();
        viewer.dec();
        assert_eq!(viewer.displayed_frames()[viewer.current], 20);
    }

    /// В обычном режиме (только триггеры) стрелки листают соседние триггеры.
    #[test]
    fn arrows_step_between_triggers_in_trigger_mode() {
        let mut viewer = viewer_for_navigation(vec![10, 20, 30], vec![10, 30]);
        viewer.show_all_frames = false;

        viewer.inc();
        assert_eq!(viewer.current, 1);
        viewer.dec();
        assert_eq!(viewer.current, 0);
        viewer.dec();
        assert_eq!(viewer.current, 0);
    }
}
