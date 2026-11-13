//! # Point preparation
//! Нормализация таймстампов точки до waveform extraction.
//!
//! Это не waveform-шаг: время кадров нельзя править после того, как
//! [`extract_waveforms`](crate::preprocess::extract_waveforms) разложил точку
//! по ключам (карта `raw` и `processed` разъедутся). Место фиксировано:
//! между загрузкой точки и [`StaticPointParams::from_point`](crate::preprocess::StaticPointParams::from_point).
//!
//! Два алгоритма:
//! - [`correct_frame_time`] — известная константа 2024_03; это тот же
//!   модулярный сдвиг, что underflow, поэтому в конвейере она участвует
//!   как fallback-кандидат внутри [`repair_frame_times`];
//! - [`repair_frame_times`] — точная модель «из времени вычли длительность
//!   по модулю 2^64» (кандидаты: acquisition time, затем известная константа)
//!   и сегментный ремонт оставшегося.
//!   Включается настройкой [`TimestampParams::repair`](crate::preprocess::TimestampParams::repair).

use std::collections::BTreeSet;

use numass::{NumassMeta, Reply, protos::rsb_event};
use serde::{Deserialize, Serialize};

use crate::{
    error::NumassError,
    preprocess::TimestampParams,
    types::{Time, nanoseconds, second, time_ns},
    utils::{format_time, repair_frame_times, timestamps_bound},
};

/// Учётная статистика нормализации таймстампов точки.
///
/// Считается один раз в [`prepare_point`], чтобы вьюверы показывали
/// «что и сколько было изменено» без повторного прогона.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairStats {
    /// Сколько таймстампов изменено известной поправкой.
    pub corrected: usize,
    /// Сколько таймстампов поставлено на шкалу underflow- или сегментным ремонтом.
    pub repaired: usize,
    /// Постоянный шаг каждого сегмента сбоя в наносекундах: сегмент
    /// заякоривается за концом предыдущей шкалы.
    pub shifts_ns: Vec<u64>,
    /// Сколько кадров удалено из-за невосстановимого времени.
    pub dropped: usize,
    /// Сколько дубликатов `(channel, timestamp)` удалено
    /// при `timestamp.drop_duplicates`.
    pub duplicates: usize,
}

impl RepairStats {
    /// Ничего не ремонтировалось и не удалялось.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.corrected == 0 && self.repaired == 0 && self.dropped == 0 && self.duplicates == 0
    }

    /// Короткая сводка для подписи у графика; `None`, если ничего не ломалось.
    ///
    /// Формат: «3 timestamps repaired (shift 2.5 s), 1 frame dropped»;
    /// при нескольких сегментах сбоя у каждого своя поправка:
    /// «… repaired (shifts 1 ms, 8 ms)». `noun` — отбрасываемое в
    /// единственном числе (`frame`/`event`), зависит от вьювера.
    #[must_use]
    pub fn label(&self, noun: &str) -> Option<String> {
        let mut parts = Vec::new();

        if self.corrected > 0 {
            parts.push(format!(
                "{} corrected",
                noun_phrase(self.corrected, "timestamp")
            ));
        }

        if self.repaired > 0 {
            let shifts = self
                .shifts_ns
                .iter()
                .map(|&shift| format_time(nanoseconds(shift as f64)))
                .collect::<Vec<_>>();
            let repaired = match shifts.as_slice() {
                // по построению у каждого поправленного сегмента есть свой шаг
                [] => format!("{} repaired", noun_phrase(self.repaired, "timestamp")),
                [shift] => format!(
                    "{} repaired (shift {})",
                    noun_phrase(self.repaired, "timestamp"),
                    shift
                ),
                shifts => format!(
                    "{} repaired (shifts {})",
                    noun_phrase(self.repaired, "timestamp"),
                    shifts.join(", ")
                ),
            };
            parts.push(repaired);
        }

        if self.dropped > 0 {
            parts.push(format!("{} dropped", noun_phrase(self.dropped, noun)));
        }

        if self.duplicates > 0 {
            parts.push(format!(
                "{} dropped",
                noun_phrase(self.duplicates, "duplicate frame")
            ));
        }

        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// Существительное, согласованное с числом: «1 frame», «2 events».
fn noun_phrase(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// Точка с нормализованными таймстампами кадров.
#[derive(Clone, Debug)]
pub struct PreparedPoint {
    /// Точка, готовая к `StaticPointParams::from_prepared_point` и extraction.
    pub point: rsb_event::Point,
    /// Что пришлось поправить и сколько кадров потеряно.
    pub stats: RepairStats,
}

/// Нормализует таймстампы кадров точки до waveform extraction.
///
/// [`TimestampParams::repair`] — общий выключатель блока:
///
/// 1. Если выключен, точка остаётся сырой; `correct` и `drop_duplicates`
///    не действуют. Дубликаты всё равно отклоняются: silent overwrite
///    в extraction запрещён.
/// 2. Если включён — [`repair_frame_times`] по acquisition time: точная
///    модель модулярного сдвига (кандидаты: acquisition time, затем известная
///    константа 2024_03 при `correct`), затем сегментный ремонт оставшихся.
///    Шкала отсчитывается от самого раннего кадра. Без metadata — ошибка.
/// 3. Удаляет кадры с невосстановимым временем.
/// 4. Проверяет уникальность `(channel, timestamp)`: одинаковое время
///    у разных каналов — нормальный общий триггер, а два кадра одного
///    канала после нормализации — ошибка данных. С
///    [`TimestampParams::drop_duplicates`] первый кадр остаётся, остальные
///    удаляются и считаются в [`RepairStats::duplicates`].
pub fn prepare_point(
    meta: Option<&NumassMeta>,
    mut point: rsb_event::Point,
    timestamps: TimestampParams,
) -> Result<PreparedPoint, NumassError> {
    let enabled = timestamps.repair;
    let timeline = if enabled {
        let acquisition = acquisition_time(meta)?;
        Some((time_ns(acquisition), timestamps_bound(acquisition)))
    } else {
        None
    };

    // Порядок обхода задаёт порядок кадров в `times`; тот же порядок
    // используется при записи результата обратно.
    let mut stats = RepairStats::default();
    let mut raw_times = Vec::new();
    for channel in &point.channels {
        for block in &channel.blocks {
            for frame in &block.frames {
                raw_times.push(frame.time);
            }
        }
    }
    let times: Vec<Option<u64>> = match timeline {
        Some((acquisition_ns, bound)) => {
            let repaired =
                repair_frame_times(&raw_times, acquisition_ns, bound, timestamps.correct);
            stats.repaired = repaired.repaired;
            stats.corrected = repaired.corrected;
            stats.shifts_ns = repaired.shifts_ns;
            repaired.times
        }
        None => raw_times.into_iter().map(Some).collect(),
    };

    let stage = if enabled {
        "repair timestamps"
    } else {
        "point timestamps"
    };
    let drop_duplicates = enabled && timestamps.drop_duplicates;

    let mut idx = 0;
    let mut seen = BTreeSet::new();
    for channel in &mut point.channels {
        for block in &mut channel.blocks {
            let frames = std::mem::take(&mut block.frames);
            let mut kept = Vec::with_capacity(frames.len());
            for mut frame in frames {
                let time = times[idx];
                idx += 1;

                let Some(time) = time else {
                    stats.dropped += 1;
                    continue;
                };
                frame.time = time;

                if seen.insert((channel.id, time)) {
                    kept.push(frame);
                } else if drop_duplicates {
                    stats.duplicates += 1;
                } else {
                    return Err(NumassError::data(format!(
                        "{stage}: channel {} has two frames with timestamp {time} ns",
                        channel.id
                    )));
                }
            }
            block.frames = kept;
        }
    }

    Ok(PreparedPoint { point, stats })
}

/// Максимум чанков у вьюверов.
///
/// Мусорный таймстамп, не прошедший ремонт (или точка без метаданных с ремонтом
/// выключенным), иначе поднял бы `time / limit` до миллиардов пустых чанков и
/// уронил wasm по памяти. 1e6 чанков — часы при шаге 1 мс.
pub const MAX_VIEW_CHUNKS: usize = 1_000_000;

/// Индекс чанка `limit_ns` для подготовленного времени, с защитой от мусора.
///
/// `limit_ns = 0` трактуется как 1 нс: шаг 0 не имеет смысла и не должен
/// делить на ноль.
pub fn chunk_index(time: u64, limit_ns: u64) -> Result<usize, NumassError> {
    let chunk = time / limit_ns.max(1);
    if chunk >= MAX_VIEW_CHUNKS as u64 {
        return Err(NumassError::data(format!(
            "point timestamp {time} ns does not fit the view timeline \
             ({MAX_VIEW_CHUNKS} chunks of {limit_ns} ns); \
             turn repair on to put broken frames back on the timeline"
        )));
    }
    Ok(chunk as usize)
}

/// Acquisition time для ремонта или контекстная ошибка.
fn acquisition_time(meta: Option<&NumassMeta>) -> Result<Time, NumassError> {
    match meta {
        Some(NumassMeta::Reply(Reply::AcquirePoint {
            acquisition_time, ..
        })) => Ok(Time::new::<second>(f64::from(*acquisition_time))),
        Some(_) => Err(NumassError::data(
            "repair timestamps: point metadata is not an acquired point",
        )),
        None => Err(NumassError::data(
            "repair timestamps: point metadata is missing acquisition time; \
             turn repair off to inspect the point without metadata",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{RepairStats, chunk_index, prepare_point};
    use crate::error::NumassError;
    use crate::preprocess::TimestampParams;
    use numass::{NumassMeta, Reply, ReplyStatus, protos::rsb_event};

    const SHIFT: u64 = 0xffff_fff9_03da_0000;

    fn meta(acquisition_s: f32) -> NumassMeta {
        let start_time = chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc();
        NumassMeta::Reply(Reply::AcquirePoint {
            acquisition_time: acquisition_s,
            start_time,
            end_time: start_time,
            external_meta: None,
            config: None,
            zero_suppression: None,
            status: ReplyStatus::Ok,
        })
    }

    /// Точка из одного канала; `times` — время каждого кадра, кадр 4 отсчёта.
    fn point(times: &[u64]) -> rsb_event::Point {
        point_with_channels(&[times])
    }

    fn point_with_channels(channels: &[&[u64]]) -> rsb_event::Point {
        rsb_event::Point {
            channels: channels
                .iter()
                .enumerate()
                .map(|(id, times)| rsb_event::point::Channel {
                    id: id as u64,
                    blocks: vec![rsb_event::point::channel::Block {
                        frames: times
                            .iter()
                            .map(|&time| rsb_event::point::channel::block::Frame {
                                time,
                                data: vec![0; 8],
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

    fn times_of(point: &rsb_event::Point) -> Vec<Vec<u64>> {
        point
            .channels
            .iter()
            .map(|channel| {
                channel
                    .blocks
                    .iter()
                    .flat_map(|block| block.frames.iter().map(|frame| frame.time))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn repair_puts_segments_on_the_point_timeline() {
        // Сбой в другом канале: последний валидный кадр и первый кадр сегмента
        // не совпадают по (channel, timestamp).
        let prepared = prepare_point(
            Some(&meta(1.0)),
            point_with_channels(&[&[0, 100, 200], &[5_000_000_000, 5_000_000_150]]),
            TimestampParams::default(),
        )
        .unwrap();

        // шкала отсчитывается от самого раннего кадра, сегмент сбоя — за ней
        assert_eq!(
            times_of(&prepared.point),
            [vec![0, 100, 200], vec![200, 350]]
        );
        assert_eq!(
            prepared.stats,
            RepairStats {
                corrected: 0,
                repaired: 2,
                shifts_ns: vec![4_999_999_800],
                dropped: 0,
                duplicates: 0,
            }
        );
    }

    #[test]
    fn known_constant_is_subtracted_once() {
        let prepared = prepare_point(
            Some(&meta(10.0)),
            point(&[0, SHIFT + 500, SHIFT + 1_000]),
            TimestampParams::default(),
        )
        .unwrap();

        assert_eq!(times_of(&prepared.point)[0], [0, 500, 1_000]);
        assert_eq!(prepared.stats.corrected, 2);
        assert_eq!(prepared.stats.repaired, 0);
        assert!(prepared.stats.dropped == 0 && prepared.stats.duplicates == 0);
    }

    /// Underflow (сеанс 2026_10): из времени кадров вычли acquisition time
    /// по модулю 2^64 — кадры восстанавливаются прибавлением acq_ns.
    #[test]
    fn underflow_is_restored_with_acquisition_ns() {
        const ACQ: u64 = 200_000_000_000; // meta(200.0)
        let bad1 = 18_000_000_000u64.wrapping_sub(ACQ);
        let bad2 = 199_997_000_000u64.wrapping_sub(ACQ);
        let prepared = prepare_point(
            Some(&meta(200.0)),
            point(&[0, bad1, bad2]),
            TimestampParams::default(),
        )
        .unwrap();

        assert_eq!(
            times_of(&prepared.point)[0],
            [0, 18_000_000_000, 199_997_000_000]
        );
        assert_eq!(prepared.stats.corrected, 0);
        assert_eq!(prepared.stats.repaired, 2);
        assert_eq!(prepared.stats.shifts_ns, [ACQ]);
    }

    #[test]
    fn unrecoverable_frames_are_dropped() {
        let prepared = prepare_point(
            Some(&meta(1.0)),
            point_with_channels(&[&[0], &[5_000_000_000, 7_000_000_000, 8_500_000_000]]),
            TimestampParams::default(),
        )
        .unwrap();

        assert_eq!(prepared.stats.dropped, 1);
        assert_eq!(times_of(&prepared.point), [vec![0], vec![0, 2_000_000_000]]);
    }

    #[test]
    fn repair_requires_metadata() {
        let err = prepare_point(None, point(&[0]), TimestampParams::default()).unwrap_err();
        assert!(matches!(err, NumassError::Data(_)));
        assert!(err.to_string().contains("turn repair off"), "{err}");
    }

    #[test]
    fn non_acquisition_metadata_is_explained() {
        let err = prepare_point(
            Some(&NumassMeta::Reply(Reply::Error {
                error_code: numass::ErrorType::UnknownError,
                description: "boom".to_owned(),
            })),
            point(&[0]),
            TimestampParams::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("not an acquired point"), "{err}");
    }

    #[test]
    fn repair_can_be_disabled_without_metadata() {
        let prepared = prepare_point(
            None,
            point(&[0, 1_000]),
            TimestampParams {
                repair: false,
                ..TimestampParams::default()
            },
        )
        .unwrap();
        assert_eq!(times_of(&prepared.point)[0], [0, 1_000]);
    }

    #[test]
    fn equal_timestamps_across_channels_are_allowed() {
        let prepared = prepare_point(
            Some(&meta(1.0)),
            point_with_channels(&[&[0, 100], &[0, 100]]),
            TimestampParams::default(),
        )
        .unwrap();
        assert_eq!(times_of(&prepared.point).len(), 2);
    }

    #[test]
    fn duplicate_channel_timestamp_is_a_data_error() {
        let err = prepare_point(
            None,
            point(&[0, 0]),
            TimestampParams {
                repair: false,
                ..TimestampParams::default()
            },
        )
        .unwrap_err();
        assert!(matches!(err, NumassError::Data(_)));
        assert!(err.to_string().contains("two frames"), "{err}");
    }

    /// Выключенный мастер оставляет точку сырой, даже если включён `correct`.
    #[test]
    fn master_switch_off_keeps_raw_timestamps() {
        let prepared = prepare_point(
            None,
            point(&[0, SHIFT + 500]),
            TimestampParams {
                correct: false,
                repair: false,
                drop_duplicates: false,
            },
        )
        .unwrap();

        assert_eq!(times_of(&prepared.point)[0], [0, SHIFT + 500]);
        assert!(prepared.stats.is_clean());
    }

    /// Дубликаты можно не отклонять, а удалять: первый кадр остаётся.
    #[test]
    fn duplicate_frames_can_be_dropped_instead_of_rejected() {
        let prepared = prepare_point(
            Some(&meta(1.0)),
            point(&[0, 0]),
            TimestampParams {
                drop_duplicates: true,
                ..TimestampParams::default()
            },
        )
        .unwrap();

        assert_eq!(times_of(&prepared.point)[0], [0]);
        assert_eq!(prepared.stats.duplicates, 1);
        assert_eq!(prepared.stats.dropped, 0);
    }

    #[test]
    fn label_reports_corrected_timestamps() {
        let stats = RepairStats {
            corrected: 2,
            ..RepairStats::default()
        };
        assert_eq!(
            stats.label("frame").as_deref(),
            Some("2 timestamps corrected")
        );
    }

    #[test]
    fn label_reports_duplicate_frames() {
        let stats = RepairStats {
            duplicates: 2,
            ..RepairStats::default()
        };
        assert_eq!(
            stats.label("frame").as_deref(),
            Some("2 duplicate frames dropped")
        );
    }

    #[test]
    fn chunk_index_caps_absurd_timestamps() {
        assert_eq!(chunk_index(1_500_000, 1_000_000).unwrap(), 1);
        assert_eq!(chunk_index(5, 0).unwrap(), 5);

        let err = chunk_index(u64::MAX, 1).unwrap_err();
        assert!(err.to_string().contains("does not fit"), "{err}");
    }

    #[test]
    fn label_hidden_when_nothing_broken() {
        assert_eq!(RepairStats::default().label("frame"), None);
        assert!(RepairStats::default().is_clean());
    }

    #[test]
    fn label_reports_repaired_and_dropped() {
        let stats = RepairStats {
            corrected: 0,
            repaired: 3,
            shifts_ns: vec![2_500_000_000],
            dropped: 1,
            duplicates: 0,
        };

        assert_eq!(
            stats.label("frame").as_deref(),
            Some("3 timestamps repaired (shift 2.5 s), 1 frame dropped")
        );
    }

    #[test]
    fn label_uses_singular_forms() {
        let stats = RepairStats {
            corrected: 0,
            repaired: 1,
            shifts_ns: vec![1_000],
            dropped: 0,
            duplicates: 0,
        };

        assert_eq!(
            stats.label("event").as_deref(),
            Some("1 timestamp repaired (shift 1 µs)")
        );
    }

    #[test]
    fn label_lists_every_shift() {
        let stats = RepairStats {
            corrected: 0,
            repaired: 6,
            shifts_ns: vec![1_000_000, 8_000_000],
            dropped: 0,
            duplicates: 0,
        };

        assert_eq!(
            stats.label("frame").as_deref(),
            Some("6 timestamps repaired (shifts 1 ms, 8 ms)")
        );
    }

    #[test]
    fn label_counts_dropped_only() {
        let stats = RepairStats {
            dropped: 2,
            ..RepairStats::default()
        };

        assert_eq!(stats.label("event").as_deref(), Some("2 events dropped"));
    }
}
