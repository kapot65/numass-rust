use std::{collections::BTreeMap, mem, ops::Range, path::PathBuf, sync::Arc};

use egui::{Visuals, mutex::Mutex};
use egui_plot::Legend;

use numass_processing::{
    debug_egui::draw_egui,
    debug_trace::{DebugTrace, trace_processed_frame, trace_raw_frame},
    numass::protos::rsb_event,
    postprocess::{PostProcessParams, post_process_frame},
    preprocess::{
        PreprocessParams, PreprocessStep, ProcessedFrame, ProcessedPoint, apply_frame_traced,
        extract_waveforms, frame_to_waveform,
    },
    process::{ProcessParams, convert_to_kev, extract_frame},
    storage::load_point,
    types::{FrameEvent, NumassFrameFast, NumassWaveformsFast, nanoseconds},
    utils::{correct_frame_time, format_time, waveform_hover_label},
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
    indexes: Arc<Mutex<Option<Vec<u64>>>>,
    current: usize,
    /// Ошибка пайплайна (скрипт/данные): рисуется банером вместо графика,
    /// снимается успешным репроцессом.
    error: Arc<Mutex<Option<String>>>,
    /// Пока идёт репроцесс, повторные клики по apply игнорируются.
    reprocess_running: Arc<Mutex<bool>>,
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
    pub async fn init_with_point(
        filepath: PathBuf,
        preprocess_params: PreprocessParams,
        process: ProcessParams,
        postprocess: PostProcessParams,
        range: Range<f32>,
    ) -> Self {
        // Битый файл — не паника: вьюер открывается с банером ошибки.
        let point = match load_point(&filepath).await {
            Ok(point) => Arc::new(point),
            Err(err) => {
                return Self {
                    preprocess_params,
                    process,
                    postprocess,
                    range,
                    point: Arc::new(rsb_event::Point::default()),
                    processed: Arc::new(Mutex::new(ProcessedPoint::default())),
                    raw_hidden_seeded: false,
                    indexes: Arc::new(Mutex::new(None)),
                    current: 0,
                    error: Arc::new(Mutex::new(Some(err.to_string()))),
                    reprocess_running: Arc::new(Mutex::new(false)),
                    trace_console: TraceConsole::default(),
                    #[cfg(target_arch = "wasm32")]
                    open: Arc::new(Mutex::new(OpenSlot::default())),
                };
            }
        };

        let viewer = Self {
            preprocess_params,
            process,
            postprocess,
            range,
            point,
            processed: Arc::new(Mutex::new(ProcessedPoint::default())),
            raw_hidden_seeded: false,
            indexes: Arc::new(Mutex::new(None)),
            current: 0,
            error: Arc::new(Mutex::new(None)),
            reprocess_running: Arc::new(Mutex::new(false)),
            trace_console: TraceConsole::default(),
            #[cfg(target_arch = "wasm32")]
            open: Arc::new(Mutex::new(OpenSlot::default())),
        };

        // Первый прогон здесь и синхронизован await'ом: вьюер появится после
        // полной загрузки, одинаково на обеих платформах.
        FilteredViewer::reprocess_task(
            Arc::clone(&viewer.point),
            viewer.preprocess_params.steps.clone(),
            viewer.process.clone(),
            viewer.postprocess,
            viewer.range.clone(),
            Arc::clone(&viewer.processed),
            Arc::clone(&viewer.indexes),
            Arc::clone(&viewer.error),
            Arc::clone(&viewer.reprocess_running),
            None,
        )
        .await;

        viewer
    }

    /// Кнопка apply: запуск репроцесса в фоне.
    fn reprocess(&mut self, ctx: eframe::egui::Context) {
        {
            let mut running = self.reprocess_running.lock();
            if *running {
                return;
            }
            *running = true;
        }

        spawn(Self::reprocess_task(
            Arc::clone(&self.point),
            self.preprocess_params.steps.clone(),
            self.process.clone(),
            self.postprocess,
            self.range.clone(),
            Arc::clone(&self.processed),
            Arc::clone(&self.indexes),
            Arc::clone(&self.error),
            Arc::clone(&self.reprocess_running),
            Some(ctx),
        ));
    }

    /// Прогон пайплайна на переданных параметрах со записью в state вьюера.
    ///
    /// Одинаковый на обеих платформах: разница только в том, где исполняет
    /// скриптовый шаг `script_worker::apply_waveforms_with` (native — локально,
    /// wasm — отдельный worker-модуль, Lua-throw не убивает интерфейс).
    #[allow(clippy::too_many_arguments)]
    async fn reprocess_task(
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
            match crate::script_worker::apply_waveforms_with(&waveforms, &steps, None).await {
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
            let events = extract_frame(&processed[time], frame, &process.algorithm, None)
                .and_then(|events| post_process_frame(events, postprocess, None))
                .map_err(|err| err.to_string())?;

            for (_, event) in events {
                if let FrameEvent::Event {
                    channel, amplitude, ..
                } = event
                {
                    let amplitude = if process.convert_to_kev {
                        convert_to_kev(&amplitude, channel, &process.algorithm)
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
                    if correct_frame_time(point_frame.time) == time {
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
            return Ok(Some((processed, trace)));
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
                let reply = crate::script_worker::apply_open_frame(&frame, &steps).await;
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

        let mut events = extract_frame(processed, &frame, &self.process.algorithm, Some(trace))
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
                    *amplitude = convert_to_kev(amplitude, *ch_id, &self.process.algorithm)
                        .map_err(|err| err.to_string())?;
                }
            }
        }
        Ok(())
    }

    fn inc(&mut self) {
        if let Some(len) = self.indexes.lock().as_ref().map(|indexes| indexes.len())
            && len > 0
            && self.current + 1 < len
        {
            self.current += 1
        }
    }

    fn dec(&mut self) {
        if self.indexes.lock().is_some() && self.current != 0 {
            self.current -= 1
        }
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
        ctx.set_visuals(Visuals::dark());

        let indexes_len = self.indexes.lock().as_ref().map(|indexes| indexes.len());
        let reprocess_running = *self.reprocess_running.lock();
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

            let apply_label = if reprocess_running {
                "processing..."
            } else {
                "apply"
            };
            if ui.button(apply_label).clicked() {
                self.reprocess(ctx.clone());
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

        if self
            .indexes
            .lock()
            .as_ref()
            .is_none_or(|indexes| indexes.is_empty())
        {
            eframe::egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    if reprocess_running {
                        ui.spinner();
                    } else {
                        ui.label("No data to display");
                    }
                });
            });
        } else {
            eframe::egui::Panel::top("position").show(ui, |ui| {
                ui.horizontal(|ui| {
                    #[cfg(not(target_arch = "wasm32"))]
                    let width = ctx.viewport_rect().width();
                    #[cfg(target_arch = "wasm32")]
                    let width = eframe::web_sys::window()
                        .unwrap()
                        .inner_width()
                        .unwrap()
                        .as_f64()
                        .unwrap() as f32;

                    ui.style_mut().spacing.slider_width = width - 450.0;

                    if let Some(len) = indexes_len {
                        slider_resp = Some(ui.add(
                            eframe::egui::Slider::new(&mut self.current, 0..=len - 1).step_by(1.0),
                        ));
                        if ui.button("<").clicked() {
                            self.dec();
                        }
                        if ui.button(">").clicked() {
                            self.inc();
                        }
                    }

                    if let Some(indexes) = self.indexes.lock().as_ref() {
                        ui.label(format_time(nanoseconds(indexes[self.current] as f64)));
                    }
                })
            });

            eframe::egui::CentralPanel::default().show(ui, |ui| {
                let plot_response = if let Some(indexes) = self.indexes.lock().as_ref() {
                    if indexes.is_empty() {
                        None
                    } else {
                        let position = indexes[self.current];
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
                    }
                } else {
                    ui.spinner();
                    None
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
}
