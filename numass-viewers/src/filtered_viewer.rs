mod preview;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use egui::mutex::Mutex;
use numass_processing::{
    debug_egui::draw_egui,
    debug_trace::DebugTrace,
    error::NumassError,
    postprocess::PostProcessParams,
    preprocess::{PreprocessParams, PreprocessStep, extract_waveforms, frame_at},
    process::ProcessParams,
    types::nanoseconds,
    utils::{format_time, waveform_hover_label},
    widgets::{HISTOGRAM_MAX, HISTOGRAM_MIN, UserInput},
};
use preview::Preview;
use std::{ops::Range, path::PathBuf, sync::Arc};

use crate::legend::LegendHidden;

#[cfg(not(target_arch = "wasm32"))]
use tokio::spawn;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local as spawn;

type Reply<T> = Arc<Mutex<Option<Result<T, NumassError>>>>;

pub struct FilteredViewer {
    filepath: PathBuf,
    preprocess_params: PreprocessParams,
    process: ProcessParams,
    postprocess: PostProcessParams,
    range: Range<f32>,
    preview: Option<Preview>,
    pending: Option<Reply<Preview>>,
    error: Option<String>,
    legend_hidden: LegendHidden,
    show_all_frames: bool,
    current: usize,
    trace_console: TraceConsole,
    // One explicitly requested replay and one plotted frame, never a history of traces.
    open: Option<(u64, Reply<DebugTrace>)>,
    cached_plot: Option<(u64, PlotOf)>,
}

/// Вывод строк [`DebugTrace::stdout`] в консоль процесса: натив — stdout,
/// wasm — консоль браузера.
///
/// При возврате к кадру график пересобирается из сохранённого следа.
/// Его строки печатаются один раз на явный запрос.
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

impl FilteredViewer {
    pub async fn init_with_point(
        filepath: PathBuf,
        preprocess_params: PreprocessParams,
        process: ProcessParams,
        postprocess: PostProcessParams,
        range: Range<f32>,
    ) -> Self {
        let result = Preview::load(
            &filepath,
            None,
            preprocess_params.clone(),
            process.clone(),
            postprocess.clone(),
            range.clone(),
        )
        .await;
        let mut viewer = Self {
            filepath,
            preprocess_params,
            process,
            postprocess,
            range,
            preview: None,
            pending: None,
            error: None,
            legend_hidden: raw_channels_hidden(),
            show_all_frames: false,
            current: 0,
            trace_console: TraceConsole::default(),
            open: None,
            cached_plot: None,
        };
        viewer.install(result);
        viewer
    }

    fn install(&mut self, result: Result<Preview, NumassError>) {
        self.pending = None;
        self.error = result.as_ref().err().map(ToString::to_string);
        self.preview = result.ok();
        self.current = self
            .current
            .min(self.displayed_frames().len().saturating_sub(1));
    }

    fn reapply_triggers(&mut self, ctx: egui::Context) {
        if self.pending.is_some() || self.tracing() {
            return;
        }
        // Release processed buffers and traces before allocating their replacements.
        let source = self.preview.take().map(|preview| preview.source);
        self.open = None;
        self.cached_plot = None;
        self.trace_console = TraceConsole::default();
        self.error = None;
        let reply = Reply::default();
        self.pending = Some(Arc::clone(&reply));
        let path = self.filepath.clone();
        let preprocess = self.preprocess_params.clone();
        let process = self.process.clone();
        let postprocess = self.postprocess.clone();
        let range = self.range.clone();
        spawn(async move {
            let result =
                Preview::load(&path, source, preprocess, process, postprocess, range).await;
            *reply.lock() = Some(result);
            ctx.request_repaint();
        });
    }

    fn tracing(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|(_, reply)| reply.lock().is_none())
    }

    fn trace_target(&self) -> Option<u64> {
        let preview = self.preview.as_ref()?;
        if !preview
            .preprocess
            .steps
            .iter()
            .any(|s| matches!(s, PreprocessStep::Script { .. }))
        {
            return None;
        }
        self.displayed_frames().get(self.current).copied()
    }

    fn request_trace(&mut self, ctx: egui::Context) {
        if self.tracing() {
            return;
        }
        let (Some(time), Some(preview)) = (self.trace_target(), &self.preview) else {
            return;
        };
        let point = Arc::clone(&preview.source.point);
        let params = preview.source.params.clone();
        let steps = preview.preprocess.steps.clone();
        let reply = Reply::default();
        self.open = Some((time, Arc::clone(&reply)));
        self.cached_plot = None;
        self.trace_console = TraceConsole::default();
        spawn(async move {
            let result = crate::worker::trace_waveforms_borrowed(
                &extract_waveforms(&point),
                &steps,
                &params,
                time,
            )
            .await;
            *reply.lock() = Some(result);
            ctx.request_repaint();
        });
    }

    fn plot_of(&mut self, time: u64) -> PlotOf {
        if let Some((key, plot)) = &self.cached_plot
            && *key == time
        {
            return plot.clone();
        }
        let plot = self.build_plot(time);
        if !matches!(plot, PlotOf::Loading) {
            self.cached_plot = Some((time, plot.clone()));
        }
        plot
    }

    fn build_plot(&self, time: u64) -> PlotOf {
        let Some(preview) = &self.preview else {
            return PlotOf::Loading;
        };
        let mut trace = DebugTrace::default();
        if let Some((key, reply)) = &self.open
            && *key == time
        {
            match reply.lock().as_ref() {
                None => return PlotOf::Loading,
                Some(Err(err)) => return PlotOf::Message(err.to_string()),
                Some(Ok(script)) => trace = script.clone(),
            }
            self.trace_console
                .flush(time, &preview.preprocess.steps, &trace);
        }
        let Some(raw) = frame_at(&preview.source.point, time) else {
            return PlotOf::Message(format!("Missing frame {time}"));
        };
        match preview.trace_frame(time, &raw, &mut trace) {
            Ok(()) => PlotOf::Ready(Arc::new(trace)),
            Err(err) => PlotOf::Message(err.to_string()),
        }
    }

    fn displayed_frames(&self) -> &[u64] {
        match &self.preview {
            Some(preview) if self.show_all_frames => &preview.all_frames,
            Some(preview) => &preview.triggers,
            None => &[],
        }
    }

    fn step_to_triggers(&mut self, forward: bool) {
        let Some(preview) = &self.preview else {
            return;
        };
        let displayed = self.displayed_frames();
        let Some(&time) = displayed.get(self.current) else {
            return;
        };
        let triggers = &preview.triggers;
        let target = if forward {
            triggers.get(triggers.partition_point(|&t| t <= time))
        } else {
            triggers[..triggers.partition_point(|&t| t < time)].last()
        };
        if let Some(target) = target
            && let Ok(pos) = displayed.binary_search(target)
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

/// Легенда вейвформ: сырые кривые каналов скрыты по умолчанию. Скрытость
/// задаётся здесь, чтобы пережить смену кадра (см. [`LegendHidden`]).
fn raw_channels_hidden() -> LegendHidden {
    let mut legend = LegendHidden::default();
    legend.hide((0..7).map(|ch| format!("ch #{}", ch + 1)));
    legend
}

/// Состояние области графика открытого кадра.
#[derive(Clone)]
enum PlotOf {
    /// Воркер ещё считает кадр.
    Loading,
    /// Ошибка отрисовки или явно запрошенной диагностики этого кадра.
    Message(String),
    /// След готов к отрисовке.
    Ready(Arc<DebugTrace>),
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

        if let Some(result) = self.pending.as_ref().and_then(|reply| reply.lock().take()) {
            self.install(result);
        }
        let reapply_running = self.pending.is_some();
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
            let tracing = self.tracing();
            if ui.add_enabled(!reapply_running && !tracing, egui::Button::new(apply_label)).clicked() {
                self.reapply_triggers(ctx.clone());
            }
            if self.trace_target().is_some() || tracing {
                let label = if tracing { "replaying point..." } else { "trace frame (replay point)" };
                if ui.add_enabled(!tracing, egui::Button::new(label))
                    .on_hover_text("Rerun applied preprocessing for the entire point. Keep script diagnostics only for this frame.")
                    .clicked() {
                    self.request_trace(ctx.clone());
                }
            }
        });

        // Ошибка пайплайна — верхняя панель: видна и в «No data»,
        // и при рисовании графика.
        if let Some(error) = self.error.as_ref() {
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
        let len = self.displayed_frames().len();
        if len == 0 {
            eframe::egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    if self.pending.is_some() {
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

                    self.current = self.current.min(len - 1);
                    slider_resp = Some(ui.add(
                        eframe::egui::Slider::new(&mut self.current, 0..=len - 1).step_by(1.0),
                    ));
                    if ui.button("<").clicked() {
                        self.dec();
                    }
                    if ui.button(">").clicked() {
                        self.inc();
                    }

                    ui.label(format_time(nanoseconds(
                        self.displayed_frames()[self.current] as f64,
                    )));
                })
            });

            eframe::egui::CentralPanel::default().show(ui, |ui| {
                let plot_response = {
                    let position = self.displayed_frames()[self.current];

                    match self.plot_of(position) {
                        PlotOf::Loading => {
                            ui.spinner();
                            None
                        }
                        PlotOf::Message(err) => {
                            plot_message(ui, err);
                            None
                        }
                        PlotOf::Ready(trace) => {
                            // Скрытость легенды хранится во вьюере: память
                            // плота забывает записи, которых нет в кадре.
                            let plot_id = crate::legend::plot_id("waveforms");
                            let response = egui_plot::Plot::new("waveforms")
                                .id(plot_id)
                                .legend(self.legend_hidden.legend())
                                .x_axis_label("Time")
                                .y_axis_label("Amplitude")
                                .x_axis_formatter(|mark, _| format_time(nanoseconds(mark.value)))
                                .label_formatter(waveform_hover_label)
                                .show(ui, |plot_ui| draw_egui(&trace, plot_ui));
                            self.legend_hidden
                                .update(&ctx, plot_id, trace.legend_names());
                            Some(response)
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
