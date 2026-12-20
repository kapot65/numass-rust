//! # Processing
//! This module contains preprocessing calculations per point.
//!

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDateTime;
use numass::{
    ExternalMeta, NumassMeta, Reply,
    protos::rsb_event::{self, point::channel::block::Frame},
};
use serde::{Deserialize, Serialize};

use crate::error::NumassError;
use crate::{
    debug_trace::DebugTrace,
    histogram::PointHistogram,
    process::{FrameDetection, HWResetParams, detect_overflow, detect_reset_channel},
    script::{PreprocessHost, ScriptRuntime},
    types::{NumassFrameFast, NumassWaveformsFast, Time, bin_time, nanoseconds, time_ns},
    utils::correct_frame_time,
};

/// Размер блока, который будет вырезан, если в нем обнаружены проблемы (в нс)
pub const CUTOFF_BIN_SIZE: u64 = 1_000_000_000;

/// Размер блока, который будет проверяться на наличие проблем (в нс)
pub const CHECK_BIN_SIZE: u64 = 10_000_000;

/// Порог по HV для проверки точки (точки с HV выше не будут проверяться)
pub const CHECK_HV_THRESHOLD: f32 = 16e3;

pub const FIR_LEFT: u16 = 6;
pub const FIR_CENTER: u16 = 15;
pub const FIR_RIGHT: u16 = 6;
pub const HEAD_BINS: u16 = 30;
pub const POINT_BASELINE_MIN: f32 = 2.0;
pub const POINT_BASELINE_MAX: f32 = 120.0;
pub const POINT_BASELINE_STEP: f32 = 0.5;

/// Неизменяемые параметры точки. Считаются один раз и пробрасываются дальше.
/// Базовая линия сюда не входит: она шаг предобработки кадра.
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct StaticPointParams {
    /// предполагаемая HV точки
    pub hv: f32,

    /// Время начала набора точки
    pub start_time: NaiveDateTime,

    /// время набора точки; на проводе — число в секундах (базовая единица uom)
    pub acquisition_time: Time,

    /// длина кадра; на проводе — число в секундах (базовая единица uom)
    pub frame_len: Time,

    /// номера блоков, которые нужно исключить из анализа
    /// размер блока равен [CUTOFF_BIN_SIZE](crate::preprocess::CUTOFF_BIN_SIZE)
    pub bad_blocks: BTreeSet<usize>,
}

impl StaticPointParams {
    /// Параметры сырой точки: известная поправка применяется к кадрам
    /// внутри bad-block detection.
    ///
    /// Ошибка данных — отсутствие acquisition-метаданных или кадра, из которого
    /// можно прочитать длину: после ремонта таймстампов точка может остаться пустой.
    pub fn from_point(
        meta: Option<NumassMeta>,
        point: &rsb_event::Point,
    ) -> Result<Self, NumassError> {
        Self::build(meta, point, correct_frame_time)
    }

    /// Параметры точки после [`prepare_point`](crate::prepare::prepare_point).
    ///
    /// Времена уже нормализованы (или явно оставлены сырыми),
    /// поэтому известная поправка повторно не применяется.
    pub fn from_prepared_point(
        meta: Option<NumassMeta>,
        point: &rsb_event::Point,
    ) -> Result<Self, NumassError> {
        Self::build(meta, point, |time| time)
    }

    fn build(
        meta: Option<NumassMeta>,
        point: &rsb_event::Point,
        normalize: impl Fn(u64) -> u64,
    ) -> Result<Self, NumassError> {
        // метаданные хранят время набора в секундах
        use crate::types::second;

        let (acquisition_time, start_time) = if let Some(NumassMeta::Reply(Reply::AcquirePoint {
            acquisition_time,
            start_time,
            ..
        })) = meta
        {
            (Time::new::<second>(f64::from(acquisition_time)), start_time)
        } else {
            return Err(NumassError::data(
                "point metadata is missing acquisition time (acquire_point reply)",
            ));
        };

        let hv = if let Some(NumassMeta::Reply(Reply::AcquirePoint {
            external_meta:
                Some(ExternalMeta {
                    hv1_value: Some(hv),
                    ..
                }),
            ..
        })) = meta
        {
            hv
        } else {
            -1.0 // TODO: fix this!
        };

        let bad_blocks = if hv > CHECK_HV_THRESHOLD {
            BTreeSet::new()
        } else {
            // ось гистограммы плотности триггеров — наносекунды
            let acquisition_ns = time_ns(acquisition_time);
            let mut trigger_density_local =
                PointHistogram::new_step(0.0..acquisition_ns as f32, CHECK_BIN_SIZE as f32);

            for channel in &point.channels {
                for block in &channel.blocks {
                    for frame in &block.frames {
                        trigger_density_local.add(0, normalize(frame.time) as f32);
                    }
                }
            }

            let mut bad_blocks = BTreeSet::new();

            // У пустой точки (все кадры отброшены ремонтом) канала 0 нет:
            // плохих блоков тоже нет.
            if let Some(density) = trigger_density_local.channels.get(&0) {
                density.iter().enumerate().for_each(|(idx, count)| {
                    if (idx + 1) as u64 * CHECK_BIN_SIZE <= acquisition_ns && *count == 0.0 {
                        let block_idx = (idx as u64 * CHECK_BIN_SIZE) / CUTOFF_BIN_SIZE;
                        bad_blocks.insert(block_idx as usize);
                    }
                });
            }

            bad_blocks
        };

        let frame_len = point
            .channels
            .first()
            .and_then(|channel| channel.blocks.first())
            .and_then(|block| block.frames.first())
            .map(|frame| bin_time(frame.data.len() / 2))
            .ok_or_else(|| {
                NumassError::data(
                    "point has no frames: cannot read the frame length (all frames were dropped?)",
                )
            })?;

        Ok(Self {
            acquisition_time,
            start_time,
            frame_len,
            hv,
            bad_blocks,
        })
    }

    /// Эффективное время набора точки: [`acquisition_time`](Self::acquisition_time)
    /// без вырезанных плохих блоков.
    pub fn effective_time(&self) -> Time {
        let removed_ns = self.bad_blocks.len() as u64 * CUTOFF_BIN_SIZE;
        self.acquisition_time - nanoseconds(removed_ns as f64)
    }
}

/// Оценка базовой линии, которую вычитают из кадра.
#[cfg_attr(
    feature = "stubgen",
    pyo3_stub_gen::derive::gen_stub_pyclass_complex_enum
)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", from_py_object)
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Baseline {
    /// Константа на канал, задаёт пользователь. Индекс — номер канала.
    Constant([f32; 7]),
    /// Среднее первых `bins` отсчётов этого кадра. Короткий кадр берётся целиком.
    Head { bins: u16 },
    /// Пик гистограммы по всем отсчётам канала на уже обработанных кадрах точки.
    Point { min: f32, max: f32, step: f32 },
}

/// Один шаг предобработки. Список выполняется по порядку, каждый шаг — один проход.
///
/// `Invert` — пустая структура: PyO3 не принимает unit-вариант в complex enum.
/// В JSON это объект `{"Invert":{}}`.
#[cfg_attr(
    feature = "stubgen",
    pyo3_stub_gen::derive::gen_stub_pyclass_complex_enum
)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", from_py_object)
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PreprocessStep {
    /// FIR-фильтр с окном `left + center + right`.
    Fir { left: u16, center: u16, right: u16 },
    /// Вычесть базовую линию.
    Baseline(Baseline),
    /// Инвертировать сигнал.
    Invert {},
    /// Слить вейвформы всех каналов кадра в одну: отсчёты складываются
    /// бин за бин. Итог остаётся под номером наименьшего канала кадра.
    Merge {},
    /// Luau-скрипт. Мутирует тот же кадр, что FIR и baseline.
    ///
    /// Скрипт возвращает `function(frame, trace)`. Второй аргумент — таблица
    /// [`DebugTrace`] или `nil`, его можно не объявлять. На время вызова
    /// доступны глобалы `static_params` (таблица `StaticPointParams` или `nil`,
    /// если метаданных нет) и `host` (таблица функций хоста `ScriptHost`).
    /// Формат кадра описан в `AVERAGE_SCRIPT`.
    Script { source: String },
}

/// Текст скрипта для шага [`PreprocessStep::Script`] — аналог
/// [`PreprocessParams::average`]. Формат кадра и глобалы
/// `static_params`/`host` описаны в подсказке редактора скриптов
/// (widgets.rs) и в `script/luau/defs.d.luau`.
pub const AVERAGE_SCRIPT: &str = include_str!("script/luau/average.luau");

/// Serde-дефолт булевых опций: включён, в отличие от `bool::default()`.
fn bool_default_true() -> bool {
    true
}

/// Что делать с таймстампами кадров до waveform extraction.
///
/// `repair` — главный выключатель блока. Выключен — точка остаётся сырой,
/// а `drop_duplicates` не действует.
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimestampParams {
    /// Главный выключатель нормализации таймстампов.
    ///
    /// Включён — точная модулярная починка по acquisition time и сегментный
    /// ремонт плюс подпараметры.
    #[serde(default = "bool_default_true")]
    pub repair: bool,
    /// Дубли `(channel, timestamp)` удалять, а не отклонять точку.
    ///
    /// Действует при включённом `repair`. По умолчанию дубликат — ошибка
    /// данных: одинаковое время у разных каналов нормально, а два кадра
    /// одного канала после нормализации нет.
    #[serde(default)]
    pub drop_duplicates: bool,
}

impl Default for TimestampParams {
    fn default() -> Self {
        Self {
            repair: true,
            drop_duplicates: false,
        }
    }
}

impl TimestampParams {
    /// Ничего не трогать: настоящий no-op.
    pub fn empty() -> Self {
        Self {
            repair: false,
            drop_duplicates: false,
        }
    }
}

/// Упорядоченный список шагов waveform → waveform плюс общая настройка точки.
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreprocessParams {
    /// Нормализация таймстампов точки до waveform extraction.
    #[serde(default)]
    pub timestamps: TimestampParams,
    pub steps: Vec<PreprocessStep>,
}

impl Default for PreprocessParams {
    /// Цепочка новой версии. От алгоритма process не зависит.
    fn default() -> Self {
        Self::average()
    }
}

impl PreprocessParams {
    /// Настоящий no-op: ни шагов, ни нормализации таймстампов.
    pub fn empty() -> Self {
        Self {
            timestamps: TimestampParams::empty(),
            steps: Vec::new(),
        }
    }

    /// FIR + пик по точке. Сохраняет числа прежнего Trapezoid.
    pub fn trapezoid() -> Self {
        Self {
            timestamps: TimestampParams::default(),
            steps: vec![Self::fir_step(), Self::point_step()],
        }
    }

    /// Только FIR, без пика по точке. Для одного живого кадра.
    pub fn trapezoid_fir() -> Self {
        Self {
            timestamps: TimestampParams::default(),
            steps: vec![Self::fir_step()],
        }
    }

    /// Голова кадра + инверсия. Сохраняет числа прежнего Average.
    pub fn average() -> Self {
        Self {
            timestamps: TimestampParams::default(),
            steps: vec![
                PreprocessStep::Baseline(Baseline::Head { bins: HEAD_BINS }),
                PreprocessStep::Invert {},
            ],
        }
    }

    fn fir_step() -> PreprocessStep {
        PreprocessStep::Fir {
            left: FIR_LEFT,
            center: FIR_CENTER,
            right: FIR_RIGHT,
        }
    }

    fn point_step() -> PreprocessStep {
        PreprocessStep::Baseline(Baseline::Point {
            min: POINT_BASELINE_MIN,
            max: POINT_BASELINE_MAX,
            step: POINT_BASELINE_STEP,
        })
    }
}

/// Канал после предобработки, кадр и точка: плоские контейнеры с отсчётами
/// в `f16` (см. [`crate::buffer`]).
///
/// `ChannelSamples::delay` — сдвиг индекса относительно сырого кадра; FIR
/// записывает сюда `left + center + right`, как прежний `offset`.
pub use crate::buffer::{ChannelSamples, ProcessedFrame, ProcessedPoint, Samples};

/// Материализует сырые кадры и проводит каждый шаг ровно один раз.
///
/// Сырые кадры остаются у вызывающего: эта функция нужна там, где они
/// действительно живы одновременно с обработанными — превью-вьюверы и
/// wasm-воркер скриптов. Математика шагов считается в `f32`, результат
/// пишется в буфер `f16` ([`Samples`]). Для batch-пути (сырые коды больше
/// не нужны) есть [`apply_waveforms_owned`]: она забирает точку и переиспользует
/// её байты.
///
/// `point` — параметры точки для скриптового шага (`None` — `point == nil`).
/// Точка раскладывается в таблицу один раз на прогон, не на кадр.
pub fn apply_waveforms_borrowed(
    waveforms: &NumassWaveformsFast<'_>,
    steps: &[PreprocessStep],
    point: Option<&StaticPointParams>,
) -> Result<ProcessedPoint, NumassError> {
    apply_borrowed(waveforms, steps, point, None)
}

/// Replay the entire applied point, giving only `time` a script trace.
/// The scratch samples are discarded: a script may change its behavior when traced.
pub fn trace_waveforms_borrowed(
    waveforms: &NumassWaveformsFast<'_>,
    steps: &[PreprocessStep],
    point: Option<&StaticPointParams>,
    time: u64,
) -> Result<DebugTrace, NumassError> {
    // Both maps iterate in timestamp order. Steps may remove channels, never frames.
    let index = waveforms
        .keys()
        .position(|&key| key == time)
        .ok_or_else(|| NumassError::data(format!("trace: no frame at {time} ns")))?;
    let mut trace = DebugTrace::default();
    apply_borrowed(waveforms, steps, point, Some((index, &mut trace)))?;
    Ok(trace)
}

fn apply_borrowed(
    waveforms: &NumassWaveformsFast<'_>,
    steps: &[PreprocessStep],
    point: Option<&StaticPointParams>,
    trace: Option<(usize, &mut DebugTrace)>,
) -> Result<ProcessedPoint, NumassError> {
    let mut buffers = waveforms
        .iter()
        .map(|(time, frame)| (*time, materialize(frame)))
        .collect::<ProcessedPoint>();
    apply_steps(&mut buffers, steps, point, trace)?;
    Ok(buffers)
}

/// Результат потребляющей материализации точки.
pub struct OwnedPoint {
    /// Предобработанные отсчёты.
    pub processed: ProcessedPoint,
    /// Результат детекторов по сырым кодам, по времени кадра.
    pub detection: BTreeMap<u64, FrameDetection>,
}

/// Материализует точку, забирая её по значению: байты кадров становятся
/// буфером отсчётов (`f16`, см. [`Samples`]).
///
/// Копий нет: кадр остаётся сырым `i16` до первого шага, который запишет
/// отсчёт, поэтому в памяти живёт только одна копия данных точки, а не две.
/// Пока байты кадра живы (до шагов), по ним же считаются детекторы сброса
/// и переполнения ([`FrameDetection`]).
///
/// Время кадров берётся как есть: в batch-пути его нормализует
/// [`prepare_point`](crate::prepare::prepare_point) (тогда же отсекаются
/// дубликаты `(канал, время)` — иначе здесь они слились бы без проверки).
///
/// Группировка та же, что у [`extract_waveforms`] + [`apply_waveforms_borrowed`]:
/// ключ — время кадра, канал — `channel.id`.
pub fn apply_waveforms_owned(
    point: rsb_event::Point,
    steps: &[PreprocessStep],
    static_params: Option<&StaticPointParams>,
    reset_detection: Option<&HWResetParams>,
) -> Result<OwnedPoint, NumassError> {
    let mut buffers = ProcessedPoint::new();
    // Время → индекс в `buffers`: группируем каналы кадра без O(n) вставок.
    let mut slots: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    let mut detection: BTreeMap<u64, FrameDetection> = BTreeMap::new();

    for channel in point.channels {
        let id = channel.id as u8;
        for block in channel.blocks {
            for mut frame in block.frames {
                let time = frame.time;
                // Детекция — по настоящим `i16`, до перезаписи байтов в `f16`.
                let raw = frame_to_waveform(&frame);
                if let Some(params) = reset_detection
                    && let Some((start, end)) = detect_reset_channel(raw, params)
                {
                    let frame_detection = detection.entry(time).or_default();
                    frame_detection.reset = Some(match frame_detection.reset {
                        Some((reset_start, reset_end)) => {
                            (start.min(reset_start), end.max(reset_end))
                        }
                        None => (start, end),
                    });
                }
                if let Some(index) = detect_overflow(id, raw) {
                    detection
                        .entry(time)
                        .or_default()
                        .overflow
                        .push((id, index, raw.len()));
                }

                // Байты кадра переиспользуются как `f16`-буфер: без аллокаций.
                let samples = Samples::from_i16_bytes(std::mem::take(&mut frame.data));
                let slot = match slots.get(&time) {
                    Some(&index) => index,
                    None => {
                        let index = buffers.len();
                        buffers.push_new(time);
                        slots.insert(time, index);
                        index
                    }
                };
                buffers
                    .frame_mut(slot)
                    .insert(id, ChannelSamples { samples, delay: 0 });
            }
        }
    }

    buffers.sort();
    apply_steps(&mut buffers, steps, static_params, None)?;
    Ok(OwnedPoint {
        processed: buffers,
        detection,
    })
}

/// Та же цепочка на одном кадре. `Baseline::Point` видит только этот кадр,
/// скрипт видит `point == nil`.
///
/// `trace` — след скрипта этого кадра (`None` — тот же проход без записи
/// геометрии). Для следа в контексте всей точки используйте
/// [`trace_waveforms_borrowed`].
pub fn apply_frame(
    frame: &NumassFrameFast<'_>,
    steps: &[PreprocessStep],
    trace: Option<&mut DebugTrace>,
) -> Result<ProcessedFrame, NumassError> {
    apply_frame_steps(materialize(frame), steps, None, trace)
}

/// Run steps on one owned frame, with point metadata available to traced scripts.
/// `Baseline::Point` still sees only this frame, not the source point.
pub fn apply_frame_steps(
    frame: ProcessedFrame,
    steps: &[PreprocessStep],
    point: Option<&StaticPointParams>,
    trace: Option<&mut DebugTrace>,
) -> Result<ProcessedFrame, NumassError> {
    let mut buffers = ProcessedPoint::from([(0u64, frame)]);
    apply_steps(&mut buffers, steps, point, trace.map(|trace| (0, trace)))?;
    Ok(buffers.remove(&0).expect("single frame buffer"))
}

fn materialize(frame: &NumassFrameFast<'_>) -> ProcessedFrame {
    frame
        .iter()
        .map(|(channel, waveform)| {
            (
                *channel,
                ChannelSamples {
                    samples: Samples::from_i16_slice(waveform),
                    delay: 0,
                },
            )
        })
        .collect()
}

fn apply_steps(
    buffers: &mut ProcessedPoint,
    steps: &[PreprocessStep],
    point: Option<&StaticPointParams>,
    mut trace: Option<(usize, &mut DebugTrace)>,
) -> Result<(), NumassError> {
    // Первый проваленный шаг останавливает цепочку: дальнейшие шаги
    // и кадры не тратятся.
    for step in steps {
        apply_step(buffers, step, point, trace.as_mut())?;
    }
    Ok(())
}

fn apply_step(
    buffers: &mut ProcessedPoint,
    step: &PreprocessStep,
    point: Option<&StaticPointParams>,
    trace: Option<&mut (usize, &mut DebugTrace)>,
) -> Result<(), NumassError> {
    match step {
        PreprocessStep::Fir {
            left,
            center,
            right,
        } => {
            for frame in buffers.values_mut() {
                for channel in frame.values_mut() {
                    apply_fir(channel, *left as usize, *center as usize, *right as usize);
                }
            }
            Ok(())
        }
        PreprocessStep::Baseline(Baseline::Constant(values)) => {
            for frame in buffers.values_mut() {
                for (channel, samples) in frame.iter_mut() {
                    let baseline = values.get(*channel as usize).copied().unwrap_or(0.0);
                    with_wide(&mut samples.samples, |wide| {
                        for sample in wide.iter_mut() {
                            *sample -= baseline;
                        }
                    });
                }
            }
            Ok(())
        }
        PreprocessStep::Baseline(Baseline::Head { bins }) => {
            let bins = *bins as usize;
            for frame in buffers.values_mut() {
                for channel in frame.values_mut() {
                    let count = bins.min(channel.samples.len());
                    if count == 0 {
                        continue;
                    }
                    with_wide(&mut channel.samples, |wide| {
                        let mean = wide[..count].iter().sum::<f32>() / count as f32;
                        for sample in wide.iter_mut() {
                            *sample -= mean;
                        }
                    });
                }
            }
            Ok(())
        }
        PreprocessStep::Baseline(Baseline::Point { min, max, step }) => {
            let peaks = histogram_peaks(&samples_histogram(buffers, *min, *max, *step));
            for frame in buffers.values_mut() {
                for (channel, samples) in frame.iter_mut() {
                    let baseline = peaks.get(*channel as usize).copied().unwrap_or(0.0);
                    with_wide(&mut samples.samples, |wide| {
                        for sample in wide.iter_mut() {
                            *sample -= baseline;
                        }
                    });
                }
            }
            Ok(())
        }
        PreprocessStep::Invert {} => {
            for frame in buffers.values_mut() {
                for channel in frame.values_mut() {
                    // Знак меняется битом/арифметикой без конвертаций.
                    channel.samples.negate_in_place();
                }
            }
            Ok(())
        }
        PreprocessStep::Merge {} => {
            for frame in buffers.values_mut() {
                merge_frame(frame);
            }
            Ok(())
        }
        // VM создаётся на один вызов шага и остаётся в текущем потоке.
        // Хост не хранит состояния, поэтому синхронизация между точками
        // не требуется. Скрипт видит кадр через буфер `f32`: VM расширяет канал
        // по одному и записывает результат обратно в `f16`.
        PreprocessStep::Script { source } => {
            let gated;
            let source = if let Some((index, _)) = trace.as_deref()
                && buffers.len() > 1
            {
                gated = selected_trace_script(source, *index);
                &gated
            } else {
                source
            };
            let runtime = ScriptRuntime::compile(source, &PreprocessHost)?;
            runtime.apply(buffers, point, trace.map(|(_, trace)| &mut **trace))?;
            Ok(())
        }
    }
}

/// `ScriptRuntime::apply` shares one trace across the call and rebuilds the
/// `static_params` table on every call. Gate only the callback's second argument
/// so that the entire step, including its closure and globals, runs in one call.
/// The original chunk runs once, before the gate's locals enter scope.
fn selected_trace_script(source: &str, index: usize) -> String {
    format!(
        r#"local step = (function(...) {source}
end)()
local index = -1
return function(frame, trace)
    index += 1
    return step(frame, if index == {index} then trace else nil)
end"#
    )
}

/// Складывает вейвформы всех каналов кадра в одну, бин за бин.
///
/// Итог хранится под номером наименьшего канала кадра: этот канал есть
/// и в сырых кодах, поэтому дальнейшая обработка (`Extract`) не теряет кадр.
/// `delay` берётся у первого канала: шаги не различают каналы, внутри
/// одного кадра он совпадает.
fn merge_frame(frame: &mut ProcessedFrame) {
    let channels = std::mem::take(frame);
    let mut merged: Option<(u8, ChannelSamples)> = None;
    for (channel, samples) in channels {
        match &mut merged {
            None => merged = Some((channel, samples)),
            Some((_, acc)) => {
                let other = samples.samples;
                with_wide(&mut acc.samples, |wide| {
                    let common = wide.len().min(other.len());
                    for (index, sample) in wide.iter_mut().enumerate().take(common) {
                        *sample += other.read(index);
                    }
                    for index in common..other.len() {
                        wide.push(other.read(index));
                    }
                });
            }
        }
    }
    if let Some((channel, samples)) = merged {
        frame.insert(channel, samples);
    }
}

fn apply_fir(channel: &mut ChannelSamples, left: usize, center: usize, right: usize) {
    let width = left + center + right;
    if width == 0 {
        return;
    }
    let samples = &mut channel.samples;
    if samples.len() < width {
        samples.truncate(0);
    } else {
        with_wide(samples, |wide| {
            let outputs = fir_in_place(wide, left, center, right);
            wide.truncate(outputs);
        });
    }
    channel.delay += width;
}

/// Раскладывает канал в переиспользуемый `f32`-буфер, даёт его шагу и записывает
/// результат обратно в `f16`.
///
/// Буфер потока живёт между вызовами: на кадр приходится одно расширение и одна
/// запись, а не конвертация на каждое чтение внутри шага.
fn with_wide(samples: &mut Samples, step: impl FnOnce(&mut Vec<f32>)) {
    WIDE.with(|wide| {
        let mut wide = wide.borrow_mut();
        samples.to_f32_into(&mut wide);
        step(&mut wide);
        samples.assign_f32(&wide);
    });
}

thread_local! {
    /// Расширенные отсчёты одного канала: переиспользуется между кадрами.
    static WIDE: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Трапецоидальное окно **на месте** по `f32`-буферу: бегущие суммы крыльев,
/// выход пишется в начало и возвращается его длина.
fn fir_in_place(values: &mut [f32], left: usize, center: usize, right: usize) -> usize {
    let width = left + center + right;
    if width == 0 || values.len() < width {
        return 0;
    }
    let denom = (left + right) as f32;
    let len = values.len();
    let outputs = len - width + 1;

    let mut left_sum: f32 = values[..left].iter().sum();
    let mut right_sum: f32 = values[left + center..width].iter().sum();

    for index in 0..outputs {
        let value = (right_sum - left_sum) / denom;

        // Сырьё для следующего окна — до записи результата в тот же слот.
        let update = (index + 1 < outputs).then(|| {
            (
                values[index],
                values[index + left],
                values[index + width],
                values[index + left + center],
            )
        });

        values[index] = value;

        if let Some((raw, raw_left, raw_width, raw_left_center)) = update {
            if left != 0 {
                left_sum += raw_left - raw;
            }
            if right != 0 {
                right_sum += raw_width - raw_left_center;
            }
        }
    }

    outputs
}

/// Трапецоидальное окно: сумма правого крыла минус сумма левого, делённая на
/// `left + right`. Центр в сумму не входит. Выход короче входа на `width - 1`;
/// `width == 0` и сигнал короче окна — пустой вектор. `delay` канала сюда не входит:
/// его растит вызывающий на `width`.
///
/// Считается бегущей суммой крыльев, `O(N)`. Для целочисленных отсчётов в точном
/// диапазоне `f32` это бит-в-бит сумма окна: частичная сумма крыла не выходит за `2^24`.
pub fn emulate_fir(waveform: &[f32], right: usize, center: usize, left: usize) -> Vec<f32> {
    let width = left + center + right;
    if width == 0 || waveform.len() < width {
        return Vec::new();
    }
    let denom = (left + right) as f32;
    let mut left_sum = waveform[..left].iter().copied().sum::<f32>();
    let mut right_sum = waveform[left + center..width].iter().copied().sum::<f32>();
    let mut out = Vec::with_capacity(waveform.len() - width + 1);
    out.push((right_sum - left_sum) / denom);
    for i in 0..waveform.len() - width {
        // Пустое крыло не трогаем: разность `x - x` на NaN дала бы NaN,
        // а прежняя сумма окна пустой срез не читает.
        if left != 0 {
            left_sum += waveform[i + left] - waveform[i];
        }
        if right != 0 {
            right_sum += waveform[i + width] - waveform[i + left + center];
        }
        out.push((right_sum - left_sum) / denom);
    }
    out
}

/// Скользящее среднее ширины `width` — фильтр низких частот.
///
/// Причинное окно `[i, i + width)` — то же, что [`emulate_fir`] с окном
/// только справа (`right = width`): выход короче входа на `width - 1`
/// отсчётов, `delay` канала растёт на `width`. Вырожденные ширины наследуют
/// семантику FIR: `width <= 1` — тождество, `width == 0` — пустой канал.
pub fn moving_average(waveform: &[f32], width: usize) -> Vec<f32> {
    emulate_fir(waveform, width, 0, 0)
}

/// Фильтр высоких частот: отсчёт минус среднее по его окрестности.
///
/// Окно ширины `width` центрировано на отсчёте (чётная ширина сдвинута
/// на пол-отсчёта влево), у краёв сигнала обрезается и нормируется на
/// фактическую длину. Длина входа не меняется, `delay` канала — тоже:
/// медленный дрейф базовой линии уходит, положение событий сохраняется.
///
/// Окно из меньше чем 3 отсчётов не задаёт окрестности: [`Err`] вместо
/// молчаливого вырожденного сигнала.
pub fn high_pass(waveform: &[f32], width: usize) -> Result<Vec<f32>, String> {
    if width < 3 {
        return Err(format!(
            "high_pass: window must be at least 3 samples, got {width}"
        ));
    }
    let half = width / 2;
    // f64, а не бегущая сумма в f32: у краёв длина окна меняется, и
    // частичная сумма длинного кадра в f32 теряет младшие биты при вычитании.
    let mut prefix = Vec::with_capacity(waveform.len() + 1);
    prefix.push(0.0f64);
    let mut acc = 0.0f64;
    for &sample in waveform {
        acc += f64::from(sample);
        prefix.push(acc);
    }
    Ok(waveform
        .iter()
        .enumerate()
        .map(|(index, &sample)| {
            let start = index.saturating_sub(half);
            let end = (start + width).min(waveform.len());
            let mean = (prefix[end] - prefix[start]) / (end - start) as f64;
            sample - mean as f32
        })
        .collect())
}

/// Гистограмма всех отсчётов уже материализованных кадров.
pub fn samples_histogram(frames: &ProcessedPoint, min: f32, max: f32, step: f32) -> PointHistogram {
    let mut histogram = PointHistogram::new_step(min..max, step);
    for frame in frames.values() {
        for (channel, samples) in frame.iter() {
            for index in 0..samples.samples.len() {
                histogram.add(*channel, samples.samples.read(index));
            }
        }
    }
    histogram
}

/// Пик гистограммы по каналам 0..6. Пустой канал остаётся 0.
pub fn histogram_peaks(histogram: &PointHistogram) -> [f32; 7] {
    let mut peaks = [0.0; 7];
    for (channel, counts) in &histogram.channels {
        if *channel >= 7 {
            continue;
        }
        let mut max_idx = 0;
        for (idx, count) in counts.iter().enumerate() {
            if *count > counts[max_idx] {
                max_idx = idx;
            }
        }
        peaks[*channel as usize] = histogram.x[max_idx];
    }
    peaks
}

/// Сырые отсчёты кадра без копирования.
///
/// Примитив для zero-copy просмотра и отрисовки: сырые коды читаются как
/// `i16` (native-endian). Не путь обработки — для неё есть
/// [`extract_waveforms`] и [`apply_waveforms_owned`].
pub(crate) fn frame_to_waveform(frame: &Frame) -> &[i16] {
    unsafe { std::slice::from_raw_parts(frame.data.as_ptr() as *const i16, frame.data.len() / 2) }
}

/// Сырые вейвформы каналов одного кадра — без копирования отсчётов.
///
/// `None` — кадра с таким временем в точке нет. Время — как у ключей
/// [`extract_waveforms`] (без нормализации).
#[must_use]
pub fn frame_at(point: &rsb_event::Point, time: u64) -> Option<NumassFrameFast<'_>> {
    let mut frame: NumassFrameFast<'_> = BTreeMap::new();

    for channel in &point.channels {
        for block in &channel.blocks {
            for point_frame in &block.frames {
                if point_frame.time == time {
                    frame.insert(channel.id as u8, frame_to_waveform(point_frame));
                }
            }
        }
    }

    (!frame.is_empty()).then_some(frame)
}

/// Раскладывает кадры точки по ключам без копирования отсчётов.
///
/// Ключ — `frame.time` как есть: точка должна быть подготовлена
/// [`prepare_point`](crate::prepare::prepare_point), который применяет
/// известную поправку и ремонт по настройкам [`TimestampParams`].
/// Для сырой точки с известной константой используйте
/// [`extract_waveforms_corrected`].
pub fn extract_waveforms(point: &rsb_event::Point) -> NumassWaveformsFast<'_> {
    extract_waveforms_with(point, |time| time)
}

/// То же, но с известной поправкой [`correct_frame_time`] на сырой точке.
///
/// Это переходный путь для вызывающих, которые ещё не прошли
/// [`prepare_point`](crate::prepare::prepare_point); для подготовленной точки
/// повторная поправка не нужна.
pub fn extract_waveforms_corrected(point: &rsb_event::Point) -> NumassWaveformsFast<'_> {
    extract_waveforms_with(point, correct_frame_time)
}

fn extract_waveforms_with(
    point: &rsb_event::Point,
    normalize: impl Fn(u64) -> u64,
) -> NumassWaveformsFast<'_> {
    let mut waveforms: NumassWaveformsFast<'_> = BTreeMap::new();

    for channel in &point.channels {
        for block in &channel.blocks {
            for frame in &block.frames {
                let entry = waveforms.entry(normalize(frame.time)).or_default();
                entry.insert(channel.id as u8, frame_to_waveform(frame));
            }
        }
    }
    waveforms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preprocess_serde_uses_base_unit_seconds() {
        use crate::types::second;

        let preprocess = StaticPointParams {
            hv: 16e3,
            start_time: chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc(),
            acquisition_time: Time::new::<second>(30.0),
            frame_len: bin_time(4096),
            bad_blocks: BTreeSet::new(),
        };

        // uom сериализует время числом в базовой единице — секундах
        let value = serde_json::to_value(&preprocess).unwrap();
        assert_eq!(value["acquisition_time"], serde_json::json!(30.0));
        assert_eq!(
            value["frame_len"],
            serde_json::json!(bin_time(4096).get::<second>())
        );

        let decoded: StaticPointParams = serde_json::from_value(value).unwrap();
        assert_eq!(
            time_ns(decoded.acquisition_time),
            time_ns(preprocess.acquisition_time)
        );
        assert_eq!(time_ns(decoded.frame_len), time_ns(preprocess.frame_len));
    }

    /// Ремонт таймстампов включён во всех обычных пресетах, кроме настоящего no-op `empty()`.
    /// Обычные пресеты включают repair, `empty()` — настоящий no-op.
    #[test]
    fn timestamp_defaults_per_preset() {
        assert_eq!(
            PreprocessParams::default().timestamps,
            TimestampParams::default()
        );
        assert_eq!(
            PreprocessParams::average().timestamps,
            TimestampParams::default()
        );
        assert_eq!(
            PreprocessParams::trapezoid().timestamps,
            TimestampParams::default()
        );
        assert_eq!(
            PreprocessParams::trapezoid_fir().timestamps,
            TimestampParams::default()
        );
        assert_eq!(
            PreprocessParams::empty().timestamps,
            TimestampParams::empty()
        );
    }

    /// Старый JSON без поля трактуется как дефолт (repair включён), а не no-op.
    #[test]
    fn missing_timestamps_deserialize_as_default() {
        let params: PreprocessParams = serde_json::from_str(r#"{"steps":[]}"#).unwrap();
        assert_eq!(params.timestamps, TimestampParams::default());
    }

    fn point_with_frames() -> rsb_event::Point {
        rsb_event::Point {
            channels: vec![rsb_event::point::Channel {
                id: 0,
                blocks: vec![rsb_event::point::channel::Block {
                    frames: vec![rsb_event::point::channel::block::Frame {
                        time: 0,
                        data: vec![0; 8],
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    /// Потребляющая материализация даёт те же числа и ту же группировку,
    /// что и путь через `extract_waveforms` + `apply_waveforms_borrowed`.
    #[test]
    fn owned_materialization_matches_borrowed() {
        use rsb_event::point::channel::block::Frame;

        let samples = |values: [i16; 3]| {
            values
                .iter()
                .flat_map(|value| value.to_ne_bytes())
                .collect::<Vec<u8>>()
        };

        let point = rsb_event::Point {
            channels: vec![
                rsb_event::point::Channel {
                    id: 0,
                    blocks: vec![rsb_event::point::channel::Block {
                        frames: vec![
                            Frame {
                                time: 5,
                                data: samples([1, -2, 3]),
                                ..Default::default()
                            },
                            Frame {
                                time: 9,
                                data: samples([4, 5, 6]),
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                rsb_event::point::Channel {
                    id: 1,
                    blocks: vec![rsb_event::point::channel::Block {
                        // тот же кадр времени 5 — каналы сливаются в один кадр
                        frames: vec![Frame {
                            time: 5,
                            data: samples([7, 8, 9]),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let steps = PreprocessParams::average().steps;
        let borrowed = apply_waveforms_borrowed(&extract_waveforms(&point), &steps, None).unwrap();
        let owned = apply_waveforms_owned(point, &steps, None, None).unwrap();

        assert_eq!(borrowed.len(), 2);
        assert_eq!(
            borrowed.keys().collect::<Vec<_>>(),
            owned.processed.keys().collect::<Vec<_>>()
        );
        // Детекция не запрашивалась — записи нет.
        assert!(owned.detection.is_empty());
        for (time, frame) in borrowed.iter() {
            let owned_frame = &owned.processed[time];
            assert_eq!(
                frame.keys().collect::<Vec<_>>(),
                owned_frame.keys().collect::<Vec<_>>()
            );
            for (channel, samples) in frame.iter() {
                assert_eq!(samples.samples, owned_frame[channel].samples);
                assert_eq!(samples.delay, owned_frame[channel].delay);
            }
        }
    }

    /// Детекторы в потребляющем пути дают то же, что [`detect_frame`]
    /// по сырому кадру: числа сбросов и переполнений не должны меняться.
    #[test]
    fn owned_detection_matches_raw_frame_detection() {
        use crate::process::{HWResetParams, detect_frame};

        let samples = |values: [i16; 4]| {
            values
                .iter()
                .flat_map(|value| value.to_ne_bytes())
                .collect::<Vec<u8>>()
        };

        let point = rsb_event::Point {
            channels: vec![
                rsb_event::point::Channel {
                    id: 0,
                    blocks: vec![rsb_event::point::channel::Block {
                        frames: vec![Frame {
                            time: 5,
                            // спад 1000 → 0 на отсчёте 1
                            data: samples([1000, 1000, 0, 0]),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                rsb_event::point::Channel {
                    id: 1,
                    blocks: vec![rsb_event::point::channel::Block {
                        frames: vec![Frame {
                            time: 5,
                            // маркер переполнения канала 1 на отсчёте 2
                            data: samples([0, 0, 8189, 0]),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let params = HWResetParams {
            window: 1,
            treshold: 800,
            size: 4,
        };
        let waveforms = extract_waveforms(&point);
        let expected = detect_frame(&waveforms[&5], Some(&params));
        let owned = apply_waveforms_owned(point, &[], None, Some(&params)).unwrap();

        // Канал 0 даёт спад на 1 (→ 1..5), канал 1 — на маркере (→ 2..6):
        // интервалы сливаются как min начала и max конца.
        assert_eq!(expected.reset, Some((1, 6)));
        assert_eq!(expected.overflow, vec![(1, 2, 4)]);
        assert_eq!(owned.detection[&5], expected);
        assert_eq!(owned.detection.len(), 1);
    }

    fn acquire_meta() -> NumassMeta {
        use crate::types::second;
        let start_time = chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc();
        NumassMeta::Reply(Reply::AcquirePoint {
            acquisition_time: Time::new::<second>(10.0).get::<second>() as f32,
            start_time,
            end_time: start_time,
            external_meta: None,
            config: None,
            zero_suppression: None,
            status: numass::ReplyStatus::Ok,
        })
    }

    #[test]
    fn from_point_without_metadata_is_data_error() {
        let err = StaticPointParams::from_point(None, &point_with_frames()).unwrap_err();
        assert!(matches!(err, NumassError::Data(_)));
        assert!(err.to_string().contains("acquisition time"), "{err}");
    }

    #[test]
    fn from_point_without_frames_is_data_error() {
        let point = rsb_event::Point::default();
        let err = StaticPointParams::from_point(Some(acquire_meta()), &point).unwrap_err();
        assert!(err.to_string().contains("no frames"), "{err}");
    }

    fn one_frame(waveform: &[i16]) -> (NumassWaveformsFast<'_>, ProcessedFrame) {
        let frame = BTreeMap::from([(0u8, waveform)]);
        let waveforms = BTreeMap::from([(0u64, frame.clone())]);
        let processed =
            apply_waveforms_borrowed(&waveforms, &PreprocessParams::average().steps, None).unwrap();
        (waveforms, processed.into_iter().next().unwrap().1)
    }

    #[test]
    fn head_then_invert_compensates_negative_pulse() {
        let mut waveform = vec![100i16; 30];
        waveform.extend([80i16; 10]);
        let (_, processed) = one_frame(&waveform);
        let samples = processed[&0].samples.to_f32();

        assert!(samples[..30].iter().all(|value| value.abs() < 1e-4));
        assert!(
            samples[30..]
                .iter()
                .all(|value| (value - 20.0).abs() < 1e-4)
        );
        assert_eq!(samples.iter().sum::<f32>() / samples.len() as f32, 5.0);
    }

    #[test]
    fn short_frame_head_uses_every_bin() {
        let waveform = [2i16, 4, 6, 8];
        let (_, processed) = one_frame(&waveform);
        let mean = processed[&0].samples.iter().sum::<f32>() / 4.0;
        assert!(mean.abs() < 1e-4);
    }

    #[test]
    fn point_peak_does_not_need_an_algorithm() {
        let waveform = vec![10i16; 20];
        let frame = BTreeMap::from([(0u8, waveform.as_slice())]);
        let waveforms = BTreeMap::from([(0u64, frame)]);
        let steps = [PreprocessStep::Baseline(Baseline::Point {
            min: POINT_BASELINE_MIN,
            max: POINT_BASELINE_MAX,
            step: POINT_BASELINE_STEP,
        })];
        let processed = apply_waveforms_borrowed(&waveforms, &steps, None).unwrap();
        // бин (10 - 2) / 0.5 = 16, центр бина 10.25
        let expected = 10.0 - 10.25;
        assert!(
            processed[&0][&0]
                .samples
                .iter()
                .all(|value| (value - expected).abs() < 1e-3)
        );
    }

    #[test]
    fn fir_runs_once_and_point_sees_filtered_samples() {
        let waveform: Vec<i16> = (0..30).map(|idx| (idx * 40) as i16).collect();
        let frame = BTreeMap::from([(0u8, waveform.as_slice())]);
        let waveforms = BTreeMap::from([(1u64, frame)]);
        let steps = [
            PreprocessStep::Fir {
                left: 1,
                center: 0,
                right: 1,
            },
            PreprocessStep::Baseline(Baseline::Point {
                min: POINT_BASELINE_MIN,
                max: POINT_BASELINE_MAX,
                step: POINT_BASELINE_STEP,
            }),
        ];

        let processed = apply_waveforms_borrowed(&waveforms, &steps, None).unwrap();
        let channel = &processed[&1][&0];
        let once = emulate_fir(
            &waveform
                .iter()
                .map(|value| *value as f32)
                .collect::<Vec<_>>(),
            1,
            0,
            1,
        );

        assert_eq!(channel.delay, 2);
        assert_eq!(channel.samples.len(), once.len());
        assert!(once.iter().all(|value| (value - 20.0).abs() < 1e-4));
        assert!(
            channel
                .samples
                .iter()
                .all(|value| (value - (20.0 - 20.25)).abs() < 1e-3)
        );
    }

    #[test]
    fn moving_average_matches_right_only_fir() {
        let waveform: Vec<f32> = (0..32).map(|i| (i * 13 % 7) as f32).collect();
        assert_eq!(
            moving_average(&waveform, 8),
            emulate_fir(&waveform, 8, 0, 0)
        );
        assert_eq!(moving_average(&waveform, 1), waveform);
        assert!(moving_average(&waveform, 0).is_empty());
    }

    #[test]
    fn high_pass_removes_drift_and_keeps_events() {
        // Линейный дрейф базовой линии + дельта-событие.
        let drift: Vec<f32> = (0..64).map(|i| i as f32 * 0.5).collect();
        let mut waveform = drift.clone();
        waveform[40] += 100.0;

        let filtered = high_pass(&waveform, 9).unwrap();

        // Длина сохраняется, в линейной области дрейф даёт ровно ноль,
        // событие остаётся на месте (ослаблено на долю окна).
        assert_eq!(filtered.len(), waveform.len());
        assert_eq!(filtered[20], 0.0);
        assert!((filtered[40] - 800.0 / 9.0).abs() < 1e-3);
        // Константный сигнал фильтр гасит целиком, включая края.
        let flat = vec![5.0f32; 16];
        assert!(high_pass(&flat, 7).unwrap().iter().all(|v| *v == 0.0));
        // Узкое окно — ошибка, а не NaN-канал.
        assert!(high_pass(&waveform, 2).is_err());
    }

    /// Независимый пересчёт окна. Бегущая сумма обязана совпасть с ним бит-в-бит
    /// на целочисленных отсчётах: встроенный трапецоид кормит FIR до вычитания базы.
    fn window_fir(waveform: &[f32], right: usize, center: usize, left: usize) -> Vec<f32> {
        let width = left + center + right;
        if width == 0 {
            return Vec::new();
        }
        waveform
            .windows(width)
            .map(|window| {
                let right_sum: f32 = window[left + center..].iter().copied().sum();
                let left_sum: f32 = window[..left].iter().copied().sum();
                (right_sum - left_sum) / (left + right) as f32
            })
            .collect()
    }

    #[test]
    fn fir_running_sum_matches_window_sum() {
        let waveform: Vec<f32> = (0..64)
            .map(|i| ((i * 17 % 41) as i16 - 20) as f32)
            .collect();
        for (left, center, right) in [(6, 15, 6), (0, 0, 8), (4, 0, 0), (1, 0, 1)] {
            assert_eq!(
                emulate_fir(&waveform, right, center, left),
                window_fir(&waveform, right, center, left),
                "left={left} center={center} right={right}"
            );
        }
        // Окно без крыльев: делитель ноль, каждый отсчёт — NaN, как у суммы окна.
        assert!(emulate_fir(&waveform, 0, 3, 0).iter().all(|v| v.is_nan()));
        assert!(emulate_fir(&waveform[..10], 6, 15, 6).is_empty());
        assert!(emulate_fir(&waveform, 0, 0, 0).is_empty());
        assert_eq!(
            emulate_fir(&waveform, 6, 15, 6).len(),
            waveform.len() - (6 + 15 + 6) + 1
        );
    }

    #[test]
    fn high_pass_edges_match_centered_window() {
        // Ширина 4: половина 2, чётное окно сдвинуто на пол-отсчёта влево.
        // index 0..1: окно [0, 4), среднее 2.5
        // index 2: [0, 4) ещё, index 3: [1, 5), index 5: хвост [3, 6).
        let waveform = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let filtered = high_pass(&waveform, 4).unwrap();
        assert_eq!(
            filtered,
            vec![
                1.0 - 2.5,
                2.0 - 2.5,
                3.0 - 2.5,
                4.0 - 3.5,
                5.0 - 4.5,
                6.0 - 5.0,
            ]
        );
    }

    #[test]
    fn merge_sums_channels_binwise() {
        let first = [1i16, 2, 3];
        let second = [10i16, 20, 30];
        let frame = BTreeMap::from([(0u8, first.as_slice()), (1u8, second.as_slice())]);
        let waveforms = BTreeMap::from([(0u64, frame)]);
        let processed =
            apply_waveforms_borrowed(&waveforms, &[PreprocessStep::Merge {}], None).unwrap();

        let frame = &processed[&0];
        assert_eq!(frame.len(), 1);
        assert_eq!(frame[&0].samples.to_f32(), vec![11.0, 22.0, 33.0]);
    }

    #[test]
    fn merge_keeps_delay_and_smallest_channel() {
        let waveform: Vec<i16> = (0..30).map(|idx| (idx * 40) as i16).collect();
        let frame = BTreeMap::from([(5u8, waveform.as_slice()), (2u8, waveform.as_slice())]);
        let waveforms = BTreeMap::from([(1u64, frame)]);
        let steps = [
            PreprocessStep::Fir {
                left: 1,
                center: 0,
                right: 1,
            },
            PreprocessStep::Merge {},
        ];

        let processed = apply_waveforms_borrowed(&waveforms, &steps, None).unwrap();

        let frame = &processed[&1];
        assert_eq!(frame.len(), 1);
        let merged = &frame[&2];
        assert_eq!(merged.delay, 2);
        assert_eq!(merged.samples.len(), 29);
        // FIR даёт 20.0 на канал, каналов два
        assert!(
            merged
                .samples
                .iter()
                .all(|value| (value - 40.0).abs() < 1e-4)
        );
    }

    #[test]
    fn script_matches_head_then_invert() {
        let mut waveform = vec![100i16; 30];
        waveform.extend([80i16; 10]);
        let frame = BTreeMap::from([(0u8, waveform.as_slice())]);
        let waveforms = BTreeMap::from([(0u64, frame)]);

        let scripted = apply_waveforms_borrowed(
            &waveforms,
            &[PreprocessStep::Script {
                source: AVERAGE_SCRIPT.to_owned(),
            }],
            None,
        )
        .unwrap();
        let builtin =
            apply_waveforms_borrowed(&waveforms, &PreprocessParams::average().steps, None).unwrap();

        assert_eq!(
            scripted[&0][&0].samples.to_f32(),
            builtin[&0][&0].samples.to_f32()
        );
        assert_eq!(scripted[&0][&0].delay, builtin[&0][&0].delay);
    }

    /// Средний скрипт пишет уровень, который вычел, горизонталью в след
    /// открытого кадра. Без следа отсчёты те же.
    #[test]
    fn average_script_records_baseline_only_when_traced() {
        use crate::debug_trace::DebugTrace;

        let mut waveform = vec![100i16; 30];
        waveform.extend([80i16; 10]);
        let frame = BTreeMap::from([(0u8, waveform.as_slice())]);
        let steps = [PreprocessStep::Script {
            source: AVERAGE_SCRIPT.to_owned(),
        }];

        let silent = apply_frame(&frame, &steps, None).unwrap();
        let mut trace = DebugTrace::default();
        let traced = apply_frame(&frame, &steps, Some(&mut trace)).unwrap();

        assert_eq!(silent[&0].samples, traced[&0].samples);
        let lines = trace.hlines.expect("baseline line");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].y, 100.0);
        assert_eq!(lines[0].channel, Some(0));
    }

    #[test]
    fn selected_trace_keeps_the_same_metadata_table_across_frames() {
        let params =
            StaticPointParams::from_prepared_point(Some(acquire_meta()), &point_with_frames())
                .unwrap();
        let frame = BTreeMap::from([(0, &[1i16][..])]);
        let waveforms = BTreeMap::from([(10, frame.clone()), (20, frame)]);
        let steps = [PreprocessStep::Script {
            source: r#"
            local first
            return function(frame, trace)
                first = first or static_params
                assert(first == static_params, 'changed metadata table')
                host.log(trace, {message = 'same point'})
            end"#
                .into(),
        }];
        apply_waveforms_borrowed(&waveforms, &steps, Some(&params)).unwrap();
        let trace = trace_waveforms_borrowed(&waveforms, &steps, Some(&params), 20).unwrap();
        assert_eq!(trace.stdout.unwrap()[0].message, "same point");
    }

    #[test]
    fn selected_trace_uses_point_baseline_and_prior_script_state() {
        let waveforms = BTreeMap::from([
            (10, BTreeMap::from([(0, &[10i16, 10, 10][..])])),
            (20, BTreeMap::from([(0, &[20i16, 20, 20][..])])),
            (30, BTreeMap::from([(0, &[20i16, 20, 20][..])])),
            (40, BTreeMap::from([(0, &[10i16, 10, 10, 10][..])])),
        ]);
        let steps = [
            PreprocessStep::Baseline(Baseline::Point {
                min: 2.0,
                max: 120.0,
                step: 0.5,
            }),
            PreprocessStep::Script {
                source: r#"
                local previous = 0
                return function(frame, trace)
                    local value = frame[0].samples[1]
                    if trace then
                        if previous == -0.25 and value == 9.75 then
                            host.log(trace, {message = 'point context'})
                        else
                            host.log(trace, {message = 'wrong context'})
                        end
                    end
                    previous = value
                end"#
                    .into(),
            },
        ];
        let trace = trace_waveforms_borrowed(&waveforms, &steps, None, 20).unwrap();
        let logs = trace.stdout.unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].message, "point context");
    }

    #[test]
    fn script_sees_static_params_and_writes_back_frame() {
        use crate::types::second;

        let waveform = [1i16, 2, 3, 4];
        let frame = BTreeMap::from([(1u8, waveform.as_slice())]);
        let waveforms = BTreeMap::from([(7u64, frame)]);
        let mut bad_blocks = BTreeSet::new();
        bad_blocks.insert(3);
        let point = StaticPointParams {
            hv: 14_000.0,
            start_time: chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc(),
            acquisition_time: Time::new::<second>(20.0),
            frame_len: bin_time(4),
            bad_blocks,
        };
        // `static_params` — обычная таблица, собранная один раз на вызов. Тест
        // проверяет её поля и запись в отсчёты канала.
        let source = r#"
            return function(frame)
                assert(static_params.hv == 14000)
                assert(static_params.acquisition_time == 20)
                assert(static_params.bad_blocks[1] == 3)
                local channel = frame[1]
                channel.samples[1] = static_params.hv
            end
        "#;

        let processed = apply_waveforms_borrowed(
            &waveforms,
            &[PreprocessStep::Script {
                source: source.to_owned(),
            }],
            Some(&point),
        )
        .unwrap();

        let samples = processed[&7][&1].samples.to_f32();
        assert_eq!(samples[0], 14_000.0);
        assert_eq!(&samples[1..], &[2.0, 3.0, 4.0]);
    }

    /// Сломанный скрипт — ошибка [`NumassError`], а не паника: во вьювере её
    /// показывает пользователь, в batch-коде паникает уже вызывающий шаг.
    #[test]
    fn broken_script_is_data_error_not_panic() {
        let frame = BTreeMap::from([(0u8, [1i16, 2, 3].as_slice())]);
        let waveforms = BTreeMap::from([(0u64, frame)]);

        // Ошибка парсинга.
        let parsed = apply_waveforms_borrowed(
            &waveforms,
            &[PreprocessStep::Script {
                source: "return function(frame".to_owned(),
            }],
            None,
        );
        let NumassError::Script(err) = parsed.expect_err("syntax must fail") else {
            panic!("parse failure must be NumassError::Script")
        };
        assert!(matches!(err, ulua::Error::SyntaxError { .. }));
        assert!(err.to_string().contains("Expected"), "{err}");

        // Ошибка исполнения на первом же кадре.
        let run = apply_waveforms_borrowed(
            &waveforms,
            &[PreprocessStep::Script {
                source: "return function(frame) error('boom in script') end".to_owned(),
            }],
            None,
        );
        let NumassError::Script(err) = run.expect_err("runtime must fail") else {
            panic!("runtime failure must be NumassError::Script")
        };
        assert!(matches!(err, ulua::Error::RuntimeError(_)));
        assert!(err.to_string().contains("boom in script"), "{err}");
    }
}
