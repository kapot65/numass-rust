//! This module contains egui widgets for processing configurations

use std::hash::{DefaultHasher, Hash, Hasher};

use crate::{
    histogram::HistogramParams,
    postprocess::{MergeChannelRule, PostProcessParams, PostProcessStep},
    preprocess::{
        AVERAGE_SCRIPT, Baseline, CHECK_BIN_SIZE, CHECK_HV_THRESHOLD, CUTOFF_BIN_SIZE, FIR_CENTER,
        FIR_LEFT, FIR_RIGHT, HEAD_BINS, POINT_BASELINE_MAX, POINT_BASELINE_MIN,
        POINT_BASELINE_STEP, PreprocessParams, PreprocessStep, TimestampParams,
    },
    process::{
        Algorithm, FIRSTPEAK_DEFAULT, HWResetParams, LIKHOVID_DEFAULT, LONGDIFF_DEFAULT,
        ProcessParams, TRAPEZOID_DEFAULT,
    },
    script,
};

pub const HISTOGRAM_MIN: f32 = -200.0;
pub const HISTOGRAM_MAX: f32 = 800.0;

pub trait UserInput {
    // draw input form and read changes from it
    fn input(&self, ui: &mut egui::Ui, ctx: &egui::Context) -> Self;
}

/// Collapsible section.
///
/// `body` runs only while the section is open, including the opening animation.
/// Widgets that edit state belong in `body`: a closed section leaves that state unchanged.
/// `header_extra` is always visible, on the same row as the title.
fn collapsing<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    title: &str,
    default_open: bool,
    header_extra: impl FnOnce(&mut egui::Ui) -> R,
    body: impl FnOnce(&mut egui::Ui),
) -> R {
    let id = ui.make_persistent_id(id);
    let mut toggle_label = false;
    let mut header = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    )
    .show_header(ui, |ui| {
        let extra = header_extra(ui);
        if ui
            .add(egui::Label::new(title).sense(egui::Sense::click()))
            .clicked()
        {
            toggle_label = true;
        }
        extra
    });
    if toggle_label {
        header.toggle();
    }
    // Fit the rail to this indented ui. A rail sized from the parent is too long by exactly
    // the indent, so the value and suffix cross the column edge at every panel width.
    let (_, extra, _) = header.body(|ui| {
        fit_slider_rail(ui);
        body(ui);
    });
    extra.inner
}

/// Room for the slider's number box plus the longest suffix these forms use ("diff treshold").
const SLIDER_SUFFIX: f32 = 96.0;

/// Size the slider rail to the width still free in `ui`.
///
/// A side panel grows to whatever its contents actually occupy, and it keeps that width, so a
/// widget that overshoots by a fixed amount grows the panel by that amount every frame until the
/// panel fills the window. A rail taken from the whole column does exactly that once anything
/// else — a checkbox, for instance — shares its row. Measure from the space left in the row.
fn fit_slider_rail(ui: &mut egui::Ui) {
    let reserved = ui.spacing().interact_size.x + ui.spacing().item_spacing.x + SLIDER_SUFFIX;
    ui.spacing_mut().slider_width = (ui.available_width() - reserved).max(48.0);
}

fn block(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    collapsing(ui, title, title, true, |_| {}, body);
}

/// Описание шага перед его контролами.
///
/// Один вид для preprocess и postprocess: описание видно сразу, без hover,
/// и не перекрывает слайдеры. Длинные подсказки (script) остаются в hover.
fn step_details(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text).small());
    ui.add_space(4.0);
}

fn step_title(step: &PreprocessStep) -> &'static str {
    match step {
        PreprocessStep::Fir { .. } => "FIR",
        PreprocessStep::Baseline(Baseline::Constant(_)) => "baseline const",
        PreprocessStep::Baseline(Baseline::Head { .. }) => "baseline head",
        PreprocessStep::Baseline(Baseline::Point { .. }) => "baseline point",
        PreprocessStep::Invert {} => "invert",
        PreprocessStep::Merge {} => "merge",
        PreprocessStep::Script { .. } => "script",
    }
}

/// Подсказка шага Script: статический каркас + host-строки из реестра
/// операций script/host.rs (`host_hover_lines`) — список функций не
/// дублируется руками. Собирается один раз.
fn script_step_hint() -> &'static str {
    static HINT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HINT.get_or_init(|| {
        let mut host = String::from(
            "  host — функции хоста, работают с буфером канала и сами обновляют снимок:\n",
        );
        for line in script::host_hover_lines() {
            host.push_str("    ");
            host.push_str(line);
            host.push('\n');
        }
        host.push_str("    host.refresh(channel) — снимок из буфера вручную\n");
        host.push_str("    как добавить свою — docs/adr/0005-embedded-scripting.md\n");
        format!(
            "\
Скрипт возвращает function(frame: Frame, trace: DebugTrace?) и меняет кадр на месте:
отсчёты копируются в таблицы на время вызова и читаются обратно в кадр.
Второй аргумент можно не объявлять: пакетный прогон передаёт nil.

frame = {{ [id канала (0-based)]: channel }}
  channel.samples — {{number}}, индексация с 1, #samples — длина
  channel.delay — сдвиг относительно сырого кадра
  укорачивать можно (samples[#samples] = nil), удлинять — нет
  убрать канал — host.remove(frame, id); frame[id] = nil делает то же, но не проходит тайпчек

trace — таблица DebugTrace или nil. host.curve/hline/vline/markers/log дописывают
  геометрию; nil ничего не пишет, битую спецификацию отклоняет в обоих случаях

Глобалы:
  static_params — зеркало StaticPointParams: hv, acquisition_time,
    frame_len (сек), start_time, bad_blocks; без метаданных точки — nil,
    правки не возвращаются в Rust
{host}
Локалы верхнего уровня — статические: вычисляются один раз при загрузке
скрипта и живут между кадрами.

Ошибки типизации показываются под редактором; имена static_params/host/channel
дополняются по Tab (типы — в scripts/defs.d.luau).
"
        )
    })
}

fn hw_reset_block(ui: &mut egui::Ui, reset: &mut HWResetParams) {
    block(ui, "hw reset detection", |ui| {
        ui.add(egui::Slider::new(&mut reset.window, 0..=100).text("diff window"));
        ui.add(egui::Slider::new(&mut reset.treshold, 0..=2000).text("diff treshold"));
        ui.add(egui::Slider::new(&mut reset.size, 0..=500).text("reset size"));
    });
}

impl HistogramParams {
    /// Same widget as [`UserInput`], but the left/right sliders stay inside
    /// `bound`. A zero-width bound cannot be a slider range, so it is skipped.
    pub fn input_bounded(&self, ui: &mut egui::Ui, bound: std::ops::RangeInclusive<f32>) -> Self {
        let mut params = self.clone();
        let (lo, hi) = (*bound.start(), *bound.end());
        block(ui, "Histogram params", |ui| {
            if lo < hi {
                ui.add(egui::Slider::new(&mut params.range.start, lo..=hi).text("left"));
                ui.add(egui::Slider::new(&mut params.range.end, lo..=hi).text("right"));
            }
            ui.add(egui::Slider::new(&mut params.bins, 10..=2000).text("bins"));
        });
        params.range.start = params.range.start.clamp(lo, hi);
        params.range.end = params.range.end.clamp(lo, hi);
        params
    }
}

impl UserInput for HistogramParams {
    fn input(&self, ui: &mut egui::Ui, _: &egui::Context) -> Self {
        self.input_bounded(ui, HISTOGRAM_MIN..=HISTOGRAM_MAX)
    }
}

fn preprocess_summary(step: &PreprocessStep) -> String {
    match step {
        PreprocessStep::Fir {
            left,
            center,
            right,
        } => format!("L{left} C{center} R{right}"),
        PreprocessStep::Baseline(Baseline::Constant(_)) => "fixed".to_owned(),
        PreprocessStep::Baseline(Baseline::Head { bins }) => format!("{bins} bins"),
        PreprocessStep::Baseline(Baseline::Point { min, max, step }) => {
            format!("{min}..{max} step {step}")
        }
        PreprocessStep::Invert {} | PreprocessStep::Merge {} => String::new(),
        PreprocessStep::Script { .. } => "luau".to_owned(),
    }
}

fn preprocess_editor(step: &mut PreprocessStep, row_id: egui::Id, ui: &mut egui::Ui) {
    match step {
        PreprocessStep::Fir {
            left,
            center,
            right,
        } => {
            step_details(
                ui,
                "Convolve every channel with a trapezoidal window: the right-wing sum minus \
                 the left-wing sum, divided by the wing width. The center does not contribute. \
                 The output is shorter by left + center + right - 1 samples, and the channel \
                 delay grows by the full window.",
            );
            ui.add(egui::Slider::new(left, 0..=32).text("left"));
            ui.add(egui::Slider::new(center, 0..=32).text("center"));
            ui.add(egui::Slider::new(right, 0..=32).text("right"));
        }
        PreprocessStep::Baseline(Baseline::Constant(values)) => {
            step_details(
                ui,
                "Subtract a fixed baseline from every sample of each channel. Sliders \
                 are labeled with the one-based channel number used by the detector.",
            );
            for (channel, value) in values.iter_mut().enumerate() {
                ui.add(
                    egui::Slider::new(value, -500.0..=2000.0).text(format!("ch{}", channel + 1)),
                );
            }
        }
        PreprocessStep::Baseline(Baseline::Head { bins }) => {
            step_details(
                ui,
                "Subtract the mean of the first bins samples of each frame. A frame \
                 shorter than bins is used entirely.",
            );
            ui.add(egui::Slider::new(bins, 1..=200).text("bins"));
        }
        PreprocessStep::Baseline(Baseline::Point { min, max, step }) => {
            step_details(
                ui,
                "Subtract the per-channel histogram peak over all processed frames of \
                 the point. The peak is searched in [min, max) with the given step.",
            );
            ui.add(egui::Slider::new(min, -200.0..=800.0).text("min"));
            ui.add(egui::Slider::new(max, -200.0..=800.0).text("max"));
            ui.add(egui::Slider::new(step, 0.05..=20.0).text("step"));
        }
        PreprocessStep::Invert {} => {
            step_details(
                ui,
                "Multiply every sample by -1. Useful for negative pulses.",
            );
        }
        PreprocessStep::Merge {} => {
            step_details(
                ui,
                "Sum the waveforms of all channels of a frame sample by sample. The \
                 result stays under the lowest channel ID of the frame.",
            );
        }
        PreprocessStep::Script { source } => {
            ui.label(
                egui::RichText::new(
                    "Run a Luau script once per frame: `function(frame, trace)` mutates \
                     the frame in place. Hover for the frame layout, globals and host \
                     functions.",
                )
                .small(),
            )
            .on_hover_text(script_step_hint());
            ui.add_space(4.0);
            let theme = if ui.visuals().dark_mode {
                egui_code_editor::ColorTheme::GRUVBOX
            } else {
                egui_code_editor::ColorTheme::GRUVBOX_LIGHT
            };
            let syntax = egui_code_editor::Syntax::lua();
            // Completer живёт между кадрами в данных egui (UserInput
            // бессостоятелен); словарь — из definitions API,
            // без ручного списка слов.
            let completer_id = row_id.with("completer");
            let mut completer = ui
                .ctx()
                .data_mut(|d| d.get_temp::<egui_code_editor::Completer>(completer_id))
                .unwrap_or_else(|| {
                    let mut completer = egui_code_editor::Completer::new_with_syntax(&syntax)
                        .with_auto_indent()
                        .with_user_words();
                    for word in script::completion_words() {
                        completer.push_word(word);
                    }
                    completer
                });
            #[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))]
            let (script_output, _) = egui_code_editor::CodeEditor::default()
                .id_source(row_id.short_debug_format())
                .with_rows(12)
                .with_theme(theme)
                .show_with_completer(ui, source, &syntax, &mut completer);

            // Ctrl+C на wasm: eframe пишет в буфер через
            // navigator.clipboard, который браузеры блокируют вне
            // secure-контекстов и при строгих политиках (см.
            // crate::web_copy). Выделение редактора отдаётся мосту,
            // который копирует его через execCommand внутри
            // пользовательского жеста.
            #[cfg(target_arch = "wasm32")]
            {
                let selection = if script_output.response.has_focus() {
                    script_output
                        .cursor_range
                        .as_ref()
                        .filter(|range| !range.is_empty())
                        .map(|range| range.slice_str(script_output.galley.text()))
                        .unwrap_or_default()
                        .to_owned()
                } else {
                    String::new()
                };
                crate::web_copy::publish_script_selection(&selection);
                crate::web_copy::ensure_shortcut_installed();
            }
            ui.ctx()
                .data_mut(|d| d.insert_temp(completer_id, completer));

            // Тайпчек на каждое изменение текста (~2 мс на кадр
            // текста). Кэш по хэшу исходника: пересчёт сам
            // восстанавливается при сдвиге шагов (удаление).
            let diags_id = row_id.with("diags");
            let mut hasher = DefaultHasher::new();
            source.as_str().hash(&mut hasher);
            let source_hash = hasher.finish();
            let diags = match ui
                .ctx()
                .data_mut(|d| d.get_temp::<(u64, Vec<ulua::TypeDiagnostic>)>(diags_id))
            {
                Some((hash, diags)) if hash == source_hash => diags,
                _ => {
                    let diags = script::check_script(source);
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(diags_id, (source_hash, diags.clone())));
                    diags
                }
            };
            if !diags.is_empty() {
                ui.add_space(4.0);
                for diag in &diags {
                    ui.label(
                        egui::RichText::new(diag.to_string())
                            .family(egui::FontFamily::Monospace)
                            .small()
                            .color(ui.visuals().error_fg_color),
                    );
                }
            }
        }
    }
}

fn preprocess_add_menu(ui: &mut egui::Ui, steps: &mut Vec<PreprocessStep>) {
    ui.menu_button("+ step", |ui| {
        if ui.button("FIR").clicked() {
            steps.push(PreprocessStep::Fir {
                left: FIR_LEFT,
                center: FIR_CENTER,
                right: FIR_RIGHT,
            });
            ui.close();
        }
        if ui.button("baseline head").clicked() {
            steps.push(PreprocessStep::Baseline(Baseline::Head { bins: HEAD_BINS }));
            ui.close();
        }
        if ui.button("baseline point").clicked() {
            steps.push(PreprocessStep::Baseline(Baseline::Point {
                min: POINT_BASELINE_MIN,
                max: POINT_BASELINE_MAX,
                step: POINT_BASELINE_STEP,
            }));
            ui.close();
        }
        if ui.button("baseline const").clicked() {
            steps.push(PreprocessStep::Baseline(Baseline::Constant([0.0; 7])));
            ui.close();
        }
        if ui.button("invert").clicked() {
            steps.push(PreprocessStep::Invert {});
            ui.close();
        }
        if ui.button("merge").clicked() {
            steps.push(PreprocessStep::Merge {});
            ui.close();
        }
        if ui.button("script").clicked() {
            steps.push(PreprocessStep::Script {
                source: AVERAGE_SCRIPT.to_owned(),
            });
            ui.close();
        }
    });
}

/// Действия строки шага, нажатые в этом кадре.
#[derive(Default)]
struct StepAction {
    remove: bool,
    move_up: bool,
    move_down: bool,
}

/// Одна компактная строка списка шагов: `⏶ ⏷ title · summary x`.
///
/// Details свёрнуты по умолчанию; тело выполняется только в открытом
/// состоянии. `⏶`/`⏷` отключены на границах списка. Это глифы из
/// egui-шрифтов; обычные `↑`/`↓` в них отсутствуют и рисуются квадратами.
fn step_row(
    ui: &mut egui::Ui,
    id: egui::Id,
    title: &str,
    summary: &str,
    can_move_up: bool,
    can_move_down: bool,
    body: impl FnOnce(&mut egui::Ui),
) -> StepAction {
    let mut action = StepAction::default();
    let mut toggle = false;

    let mut header =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
            .show_header(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(can_move_up, egui::Button::new("⏶").small())
                        .on_hover_text("move up")
                        .clicked()
                    {
                        action.move_up = true;
                    }
                    if ui
                        .add_enabled(can_move_down, egui::Button::new("⏷").small())
                        .on_hover_text("move down")
                        .clicked()
                    {
                        action.move_down = true;
                    }
                    if ui
                        .add(egui::Label::new(title).sense(egui::Sense::click()))
                        .clicked()
                    {
                        toggle = true;
                    }
                    if !summary.is_empty() {
                        ui.label(egui::RichText::new(format!("· {summary}")).weak());
                    }
                    if ui.small_button("x").clicked() {
                        action.remove = true;
                    }
                });
            });
    if toggle {
        header.toggle();
    }
    header.body(|ui| {
        fit_slider_rail(ui);
        body(ui);
    });
    action
}

/// UI-only identity списка шагов.
///
/// Хранится в egui temp-памяти по id списка: переживает reorder, повторные
/// одинаковые шаги и правку содержимого. В модели и на проводе её нет.
#[derive(Clone)]
struct StepIds {
    next: u64,
    ids: Vec<u64>,
}

fn load_step_ids(ctx: &egui::Context, id: egui::Id, len: usize) -> StepIds {
    let mut state = ctx
        .data_mut(|data| data.get_temp::<StepIds>(id))
        .unwrap_or(StepIds {
            next: 0,
            ids: Vec::new(),
        });
    while state.ids.len() < len {
        state.ids.push(state.next);
        state.next += 1;
    }
    state.ids.truncate(len);
    state
}

fn save_step_ids(ctx: &egui::Context, id: egui::Id, state: StepIds) {
    ctx.data_mut(|data| data.insert_temp(id, state));
}

/// Применяет действие строки к шагу вместе с его UI-id.
///
/// Id переезжает вместе с шагом, поэтому collapsed/editor state не
/// переходит на соседнюю строку.
fn apply_step_action<T>(steps: &mut Vec<T>, ids: &mut StepIds, idx: usize, action: StepAction) {
    if action.remove {
        steps.remove(idx);
        ids.ids.remove(idx);
    } else if action.move_up && idx > 0 {
        steps.swap(idx, idx - 1);
        ids.ids.swap(idx, idx - 1);
    } else if action.move_down && idx + 1 < steps.len() {
        steps.swap(idx, idx + 1);
        ids.ids.swap(idx, idx + 1);
    }
}

/// Общий список шагов: reorder, удаление, стабильные ids и меню добавления.
fn step_list<T>(
    ui: &mut egui::Ui,
    list_id: &str,
    steps: &mut Vec<T>,
    title: impl Fn(&T) -> &'static str,
    summary: impl Fn(&T) -> String,
    mut editor: impl FnMut(&mut T, egui::Id, &mut egui::Ui),
    add_menu: impl FnOnce(&mut egui::Ui, &mut Vec<T>),
) {
    let len = steps.len();
    let ids_id = ui.make_persistent_id((list_id, "ids"));
    let mut ids = load_step_ids(ui.ctx(), ids_id, len);

    let mut pending = None;

    for (idx, step) in steps.iter_mut().enumerate() {
        let row_id = ui.make_persistent_id((list_id, "row", ids.ids[idx]));
        let action = step_row(
            ui,
            row_id,
            title(step),
            &summary(step),
            idx > 0,
            idx + 1 < len,
            |ui| editor(step, row_id, ui),
        );
        if action.remove || action.move_up || action.move_down {
            pending = Some((idx, action));
        }
    }

    if let Some((idx, action)) = pending {
        apply_step_action(steps, &mut ids, idx, action);
    }

    ui.horizontal_wrapped(|ui| add_menu(ui, steps));

    while ids.ids.len() < steps.len() {
        ids.ids.push(ids.next);
        ids.next += 1;
    }
    ids.ids.truncate(steps.len());
    save_step_ids(ui.ctx(), ids_id, ids);
}

impl TimestampParams {
    /// Один ряд настроек таймстампов: мастер-галочка и раскрывающиеся
    /// подпараметры.
    ///
    /// Скрыт по умолчанию, чтобы не занимать панель: при раскрытии видны
    /// details и две опции. Выключенный мастер оставляет точку сырой,
    /// поэтому подчекбосы становятся недоступны.
    pub fn input_row(&self, ui: &mut egui::Ui) -> Self {
        let mut params = *self;
        let id = ui.make_persistent_id("timestamp-params");
        let state =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
        let open = state.is_open();
        let mut toggle = false;

        let mut header = state.show_header(ui, |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut params.repair, "repair timestamps");
                if ui
                    .small_button(if open { "⏷" } else { "⏵" })
                    .on_hover_text("timestamp options")
                    .clicked()
                {
                    toggle = true;
                }
            });
        });
        if toggle {
            header.toggle();
        }
        header.body(|ui| {
            step_details(
                ui,
                "Normalize frame timestamps before waveform steps: known offset correction, \
                 segment repair against acquisition metadata, and duplicate handling.",
            );
            ui.add_enabled_ui(params.repair, |ui| {
                ui.checkbox(&mut params.correct, "correct known offset");
                step_details(
                    ui,
                    "Subtract the known constant from timestamps of the affected detector \
                     sessions.",
                );
                ui.checkbox(&mut params.drop_duplicates, "drop duplicate frames");
                step_details(
                    ui,
                    "When two frames of one channel share a timestamp, keep the first and drop \
                     the rest instead of rejecting the point. Dropped duplicates are counted in \
                     the label.",
                );
            });
        });

        params
    }
}

impl UserInput for PreprocessParams {
    fn input(&self, ui: &mut egui::Ui, _: &egui::Context) -> Self {
        let mut steps = self.steps.clone();
        let mut timestamps = self.timestamps;

        block(ui, "Preprocess", |ui| {
            timestamps = timestamps.input_row(ui);
            ui.separator();

            step_list(
                ui,
                "preprocess-steps",
                &mut steps,
                step_title,
                preprocess_summary,
                preprocess_editor,
                preprocess_add_menu,
            );
        });

        PreprocessParams { timestamps, steps }
    }
}
impl UserInput for ProcessParams {
    fn input(&self, ui: &mut egui::Ui, _: &egui::Context) -> Self {
        let mut algorithm = self.algorithm.to_owned();
        let mut convert_to_kev = self.convert_to_kev;

        block(ui, "Processing params", |ui| {
            // One wrapping row: a fixed row overflows the params panel.
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(egui::RadioButton::new(
                        algorithm == Algorithm::Max {},
                        "Max",
                    ))
                    .clicked()
                {
                    algorithm = Algorithm::Max {}
                }

                if ui
                    .add(egui::RadioButton::new(
                        matches!(algorithm, Algorithm::Likhovid { .. }),
                        "Likhovid",
                    ))
                    .clicked()
                {
                    algorithm = LIKHOVID_DEFAULT
                }

                if ui
                    .add(egui::RadioButton::new(
                        matches!(algorithm, Algorithm::FirstPeak { .. }),
                        "FirstPeak",
                    ))
                    .clicked()
                {
                    algorithm = FIRSTPEAK_DEFAULT
                }

                if ui
                    .add(egui::RadioButton::new(
                        matches!(algorithm, Algorithm::Trapezoid { .. }),
                        "Trapezoid",
                    ))
                    .clicked()
                {
                    algorithm = TRAPEZOID_DEFAULT
                }
                if ui
                    .add(egui::RadioButton::new(
                        matches!(algorithm, Algorithm::LongDiff { .. }),
                        "LongDiff",
                    ))
                    .clicked()
                {
                    algorithm = LONGDIFF_DEFAULT
                }
                if ui
                    .add(egui::RadioButton::new(
                        matches!(algorithm, Algorithm::Average {}),
                        "Average",
                    ))
                    .clicked()
                {
                    algorithm = Algorithm::Average {}
                }
            });

            match &mut algorithm {
                Algorithm::Max {} | Algorithm::Average {} => {}
                Algorithm::Likhovid { left, right } => {
                    ui.add(egui::Slider::new(left, 0..=30).text("left"));
                    ui.add(egui::Slider::new(right, 0..=40).text("right"));
                }
                Algorithm::FirstPeak { threshold, left } => {
                    ui.add(egui::Slider::new(left, 0..=30).text("left"));
                    ui.add(egui::Slider::new(threshold, 0..=400).text("threshold"));
                }
                Algorithm::Trapezoid {
                    treshold,
                    min_length,
                    skip,
                    reset_detection,
                } => {
                    block(ui, "extraction", |ui| {
                        ui.add(egui::Slider::new(treshold, 0..=100).text("treshold"));
                        ui.add(egui::Slider::new(min_length, 0..=100).text("min length"));
                    });
                    hw_reset_block(ui, reset_detection);
                    ui.horizontal(|ui| {
                        ui.label("skip:");
                        ui.radio_value(skip, None, "none");
                        ui.radio_value(skip, Some(crate::process::SkipOption::Bad), "bad");
                        ui.radio_value(skip, Some(crate::process::SkipOption::Good), "good");
                    });
                }
                Algorithm::LongDiff { reset_detection } => {
                    hw_reset_block(ui, reset_detection);
                }
            }

            ui.checkbox(&mut convert_to_kev, "convert to keV");
        });

        ProcessParams {
            algorithm,
            convert_to_kev,
        }
    }
}

fn postprocess_summary(step: &PostProcessStep) -> String {
    match step {
        PostProcessStep::GroupByTime { max_gap_ns } => format!("{max_gap_ns} ns"),
        PostProcessStep::DropBadBlocks {} | PostProcessStep::LegacySplitMerge {} => String::new(),
        PostProcessStep::DropChannels { channels } => {
            if channels.is_empty() {
                "none".to_owned()
            } else {
                format!("{} ch", channels.len())
            }
        }
        PostProcessStep::SuppressBelowAmplitude { threshold } => format!("{threshold}"),
        PostProcessStep::MergeEvents { channel_rule } => match channel_rule {
            MergeChannelRule::LegacyTopology => "legacy topology".to_owned(),
            MergeChannelRule::AllChannels => "all channels".to_owned(),
        },
    }
}

fn postprocess_editor(
    step: &mut PostProcessStep,
    _row_id: egui::Id,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
) {
    match step {
        PostProcessStep::GroupByTime { max_gap_ns } => {
            step_details(
                ui,
                "Group consecutive records whose effective times differ by less than max gap. \
                 Chaining can make a group longer than max gap. This step changes grouping only; \
                 it does not sum amplitudes.",
            );
            ui.add(egui::Slider::new(max_gap_ns, 1..=100_000).text("max gap, ns"));
        }
        PostProcessStep::DropBadBlocks {} => {
            step_details(
                ui,
                format!(
                    "Drop every frame or group assigned to a block marked as bad during preprocessing. \
                     Bad blocks are detected in {} s blocks using {} s subblocks for points \
                     with HV below {} keV. This step does not recompute the bad-block list.",
                    CUTOFF_BIN_SIZE as f32 * 1e-9,
                    CHECK_BIN_SIZE as f32 * 1e-9,
                    CHECK_HV_THRESHOLD * 1e-3
                ),
            );
        }
        PostProcessStep::DropChannels { channels } => {
            step_details(
                ui,
                "Drop Event records from the selected channels. Preserve Overflow, Reset, \
                 Frame records and empty groups.",
            );
            for row in [0u8, 3, 6].iter() {
                ui.horizontal(|ui| {
                    for channel in *row..(*row + 3).min(7) {
                        let mut selected = channels.contains(&channel);
                        if ui
                            .checkbox(&mut selected, format!("{}", channel + 1))
                            .changed()
                        {
                            if selected {
                                channels.push(channel);
                            } else {
                                channels.retain(|&selected| selected != channel);
                            }
                        }
                    }
                });
            }
        }
        PostProcessStep::SuppressBelowAmplitude { threshold } => {
            step_details(
                ui,
                "Drop Event records with amplitude below min amplitude. Records exactly \
                 at the threshold are kept. The threshold uses the current amplitude units, \
                 which are keV after convert-to-keV conversion.",
            );
            ui.add(egui::Slider::new(threshold, -100.0..=100.0).text("min amplitude"));
        }
        PostProcessStep::LegacySplitMerge {} => {
            step_details(
                ui,
                "Legacy detector compatibility: merge neighboring Event records around \
                 channel 6 (internal channel 5) within a continuous window strictly below \
                 200 ns, without a topology check. The historical size = 0 behaviour is preserved.",
            );
        }
        PostProcessStep::MergeEvents { channel_rule } => {
            step_details(
                ui,
                "Merge eligible Event records within each current group. The first event in \
                 stable time order supplies the output time, channel and size; later amplitudes \
                 are added to it.",
            );
            ui.horizontal(|ui| {
                ui.radio_value(
                    channel_rule,
                    MergeChannelRule::LegacyTopology,
                    "legacy topology",
                );
                ui.radio_value(channel_rule, MergeChannelRule::AllChannels, "all channels");
            });
            if *channel_rule == MergeChannelRule::LegacyTopology {
                let image = if ctx.global_style().visuals.dark_mode {
                    egui::include_image!("../resources/detector_dark.svg")
                } else {
                    egui::include_image!("../resources/detector_light.svg")
                };
                ui.image(image);
            }
        }
    }
}

fn postprocess_add_menu(ui: &mut egui::Ui, steps: &mut Vec<PostProcessStep>) {
    ui.menu_button("+ step", |ui| {
        if ui.button("group by time").clicked() {
            steps.push(PostProcessStep::GroupByTime { max_gap_ns: 5_000 });
            ui.close();
        }
        if ui.button("drop bad blocks").clicked() {
            steps.push(PostProcessStep::DropBadBlocks {});
            ui.close();
        }
        if ui.button("drop channels").clicked() {
            steps.push(PostProcessStep::DropChannels {
                channels: Vec::new(),
            });
            ui.close();
        }
        if ui.button("zero suppression").clicked() {
            steps.push(PostProcessStep::SuppressBelowAmplitude { threshold: 0.0 });
            ui.close();
        }
        if ui.button("merge events").clicked() {
            steps.push(PostProcessStep::MergeEvents {
                channel_rule: MergeChannelRule::LegacyTopology,
            });
            ui.close();
        }

        ui.separator();
        ui.label(egui::RichText::new("legacy detector").weak());
        if ui.button("legacy split merge").clicked() {
            steps.push(PostProcessStep::LegacySplitMerge {});
            ui.close();
        }
    });
}

impl UserInput for PostProcessParams {
    fn input(&self, ui: &mut egui::Ui, ctx: &egui::Context) -> Self {
        let mut steps = self.steps.clone();

        block(ui, "Postprocessing", |ui| {
            step_list(
                ui,
                "postprocess-steps",
                &mut steps,
                |step: &PostProcessStep| step.name(),
                postprocess_summary,
                |step, row_id, ui| postprocess_editor(step, row_id, ui, ctx),
                postprocess_add_menu,
            );
        });

        PostProcessParams { steps }
    }
}

#[cfg(test)]
mod tests {
    use super::{StepAction, StepIds, apply_step_action};

    fn steps() -> Vec<String> {
        ["a", "b", "c"].map(str::to_owned).to_vec()
    }

    fn ids() -> StepIds {
        StepIds {
            next: 3,
            ids: vec![10, 11, 12],
        }
    }

    /// Reorder переносит UI-id вместе с шагом.
    #[test]
    fn reorder_moves_ui_id_with_the_step() {
        let mut steps = steps();
        let mut ids = ids();

        apply_step_action(
            &mut steps,
            &mut ids,
            0,
            StepAction {
                move_down: true,
                ..StepAction::default()
            },
        );

        assert_eq!(steps, ["b", "a", "c"]);
        assert_eq!(ids.ids, [11, 10, 12]);
    }

    /// Удаление убирает ровно один id, остальные не сдвигаются по значению.
    #[test]
    fn remove_drops_only_the_target_id() {
        let mut steps = steps();
        let mut ids = ids();

        apply_step_action(
            &mut steps,
            &mut ids,
            1,
            StepAction {
                remove: true,
                ..StepAction::default()
            },
        );

        assert_eq!(steps, ["a", "c"]);
        assert_eq!(ids.ids, [10, 12]);
    }

    /// Граничные строки не двигаются, ids остаются на месте.
    #[test]
    fn edges_do_not_move() {
        let mut steps = steps();
        let mut ids = ids();

        apply_step_action(
            &mut steps,
            &mut ids,
            0,
            StepAction {
                move_up: true,
                ..StepAction::default()
            },
        );
        apply_step_action(
            &mut steps,
            &mut ids,
            2,
            StepAction {
                move_down: true,
                ..StepAction::default()
            },
        );

        assert_eq!(steps, ["a", "b", "c"]);
        assert_eq!(ids.ids, [10, 11, 12]);
    }
}
