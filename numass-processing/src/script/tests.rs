use std::{cell::Cell, collections::BTreeSet, rc::Rc};

use ulua::rt::LuaSerdeExt;
use ulua::{Buffer, Function, Lua, Table};

use super::buffer::BUFFERS;
use super::defs::{SCRIPT_DEFS, parse_defs};
use super::{
    PreprocessHost, ScriptError, ScriptHost, ScriptRuntime, check_script, host_hover_lines,
};
use crate::preprocess::{
    AVERAGE_SCRIPT, ChannelSamples, ProcessedFrame, ProcessedPoint, StaticPointParams, emulate_fir,
    high_pass, moving_average,
};

/// Ключи таблицы как отсортированное множество (сверки defs/hover).
fn table_keys(table: &Table) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    table
        .for_each::<String, ulua::Value>(|key, _| {
            keys.insert(key);
            Ok(())
        })
        .unwrap();
    keys
}

/// Прогоняет `source` на кадре с одним каналом №0 и возвращает канал.
///
/// Сжимает общий тест-бойлерплейт; многокадровые/пустые/кастомные
/// сценарии остаются в тестах развёрнутыми. Ошибка `apply` — наружу
/// (тесты на `RuntimeError`), ошибка компиляции — паника.
fn run_script(
    source: &str,
    host: &dyn ScriptHost,
    samples: Vec<f32>,
    delay: usize,
) -> Result<ChannelSamples, ScriptError> {
    let runtime = ScriptRuntime::compile(source, host).unwrap();
    let mut frames = ProcessedPoint::from([(
        0u64,
        ProcessedFrame::from([(
            0u8,
            ChannelSamples {
                samples: samples.into(),
                delay,
            },
        )]),
    )]);
    runtime.apply(&mut frames, None, None)?;
    Ok(frames
        .into_iter()
        .next()
        .unwrap()
        .1
        .into_iter()
        .next()
        .unwrap()
        .1)
}

/// Один отсчёт канала `channel` в кадре (для тестов с ручной правкой).
fn set_sample(frame: &mut ProcessedFrame, channel: u8, value: f32) {
    let mut widened = frame[&channel].samples.to_f32();
    widened[0] = value;
    frame
        .get_mut(&channel)
        .unwrap()
        .samples
        .assign_f32(&widened);
}

fn two_channels() -> ProcessedFrame {
    ProcessedFrame::from([
        (
            0u8,
            ChannelSamples {
                samples: (vec![1.0, 2.0]).into(),
                delay: 0,
            },
        ),
        (
            1,
            ChannelSamples {
                samples: (vec![3.0, 4.0]).into(),
                delay: 0,
            },
        ),
    ])
}

/// Пользовательский хост регистрируется при сборке VM и доступен
/// во всех кадрах одного рантайма.
#[test]
fn host_is_installed_once_per_vm() {
    struct MarkHost {
        installs: Rc<Cell<u32>>,
        calls: Rc<Cell<u32>>,
    }

    impl ScriptHost for MarkHost {
        fn install(&self, lua: &Lua, host: &Table) -> Result<(), ScriptError> {
            self.installs.set(self.installs.get() + 1);
            let calls = self.calls.clone();
            host.set(
                "mark",
                lua.create_function(move |_, ()| {
                    calls.set(calls.get() + 1);
                    Ok(7.0)
                })?,
            )?;
            Ok(())
        }
    }

    let host = MarkHost {
        installs: Rc::new(Cell::new(0)),
        calls: Rc::new(Cell::new(0)),
    };
    let runtime = ScriptRuntime::compile(
        include_str!("luau/tests/custom_hosts/host_is_installed_once_per_vm.luau"),
        &host,
    )
    .unwrap();

    let channel = || ChannelSamples {
        samples: (vec![1.0, 2.0]).into(),
        delay: 0,
    };
    let mut frames = ProcessedPoint::from([
        (0u64, ProcessedFrame::from([(0u8, channel())])),
        (1, ProcessedFrame::from([(0u8, channel())])),
    ]);
    runtime.apply(&mut frames, None, None).unwrap();

    assert_eq!(host.installs.get(), 1);
    assert_eq!(host.calls.get(), 2);
    assert_eq!(frames[&0][&0].samples.to_f32()[0], 7.0);
    assert_eq!(frames[&1][&0].samples.to_f32()[0], 7.0);
}

/// Сравнение с допуском `f16`: буфер кадров хранится в `f16`, точное
/// равенство с `f32`-эталоном проверять нельзя.
fn assert_close(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        let tolerance = 1e-2 * (1.0 + expected.abs());
        assert!(
            (actual - expected).abs() <= tolerance,
            "sample {index}: {actual} vs {expected}"
        );
    }
}

/// Скрипт продолжает работать с таблицей после host-операции: `host.fir`
/// обновляет снимок сам, без ручного `refresh`.
#[test]
fn host_fir_refreshes_snapshot() {
    let samples: Vec<f32> = (0..16).map(|i| i as f32).collect();
    let channel = run_script(
        include_str!("luau/tests/host_fir_refreshes_snapshot.luau"),
        &PreprocessHost,
        samples.clone(),
        0,
    )
    .unwrap();

    let expected: Vec<f32> = emulate_fir(&samples, 1, 0, 1)
        .iter()
        .map(|v| v * 2.0)
        .collect();
    assert_close(&channel.samples.to_f32(), &expected);
    // `host.fir` увеличивает delay на ширину окна, как `PreprocessStep::Fir`.
    assert_eq!(channel.delay, 2);
}

#[test]
fn channel_buffer_is_private_even_if_script_sets_the_old_key() {
    let channel = run_script(
        r#"return function(frame)
            local ch = frame[0]
            assert(ch.__buffer == nil)
            ch.__buffer = buffer.create(4)
            host.refresh(ch)
            host.fir(ch, 0, 0, 1)
        end"#,
        &PreprocessHost,
        vec![3., 5.],
        0,
    )
    .unwrap();
    assert_eq!(channel.samples.to_f32(), vec![3., 5.]);
}

#[test]
fn host_fir_delay_can_exceed_u16() {
    let channel = run_script(
        "return function(frame) host.fir(frame[0], 40000, 0, 40000) end",
        &PreprocessHost,
        vec![1.0; 80_000],
        3,
    )
    .unwrap();
    assert_eq!(channel.delay, 80_003);
    assert_eq!(channel.samples.to_f32(), vec![0.0]);
}

#[test]
fn host_fir_rejects_two_empty_wings() {
    let result = run_script(
        "return function(frame) host.fir(frame[0], 0, 3, 0) end",
        &PreprocessHost,
        vec![1.0; 4],
        0,
    );
    assert!(matches!(result, Err(e) if e.to_string().contains("host.fir")));
}

#[test]
#[ignore = "release timing: run alone with --nocapture"]
fn benchmark_host_fir() {
    let runtime = ScriptRuntime::compile(
        "return function(frame) host.fir(frame[0], 6, 15, 6) end",
        &PreprocessHost,
    )
    .unwrap();
    let input = ProcessedFrame::from([(
        0,
        ChannelSamples {
            samples: (0..1024)
                .map(|i| (i % 23) as f32)
                .collect::<Vec<_>>()
                .into(),
            delay: 0,
        },
    )]);
    let mut timings = Vec::new();
    for batch in 0..12 {
        let mut frames: ProcessedPoint = (0..1000).map(|id| (id, input.clone())).collect();
        let start = std::time::Instant::now();
        runtime.apply(&mut frames, None, None).unwrap();
        let elapsed = start.elapsed().as_nanos() / frames.len() as u128;
        assert_eq!(frames[&999][&0].delay, 27);
        if batch != 0 {
            timings.push(elapsed);
        }
    }
    timings.sort_unstable();
    eprintln!("host.fir ns/frame: {timings:?}; median {}", timings[5]);
}

/// `host.fir` без последующих правок даёт те же числа, что нативный FIR.
#[test]
fn host_fir_matches_native_fir() {
    let samples: Vec<f32> = (0..64).map(|i| (i * 7 % 23) as f32 - 11.0).collect();
    let channel = run_script(
        include_str!("luau/tests/host_fir_matches_native_fir.luau"),
        &PreprocessHost,
        samples.clone(),
        3,
    )
    .unwrap();

    assert_close(&channel.samples.to_f32(), &emulate_fir(&samples, 6, 15, 6));
    assert_eq!(channel.delay, 3 + 27);
}

/// `host.lpf` — скользящее среднее: те же числа, что у нативной
/// [`moving_average`], `delay` растёт на ширину окна.
#[test]
fn host_lpf_matches_native_moving_average() {
    let samples: Vec<f32> = (0..48).map(|i| (i * 11 % 29) as f32 - 14.0).collect();
    let channel = run_script(
        include_str!("luau/tests/host_lpf_matches_native_moving_average.luau"),
        &PreprocessHost,
        samples.clone(),
        3,
    )
    .unwrap();

    assert_close(&channel.samples.to_f32(), &moving_average(&samples, 8));
    assert_eq!(channel.delay, 3 + 8);
}

/// `host.hpf` вычитает локальное среднее: длина и `delay` канала
/// сохраняются, дрейф базовой линии уходит.
#[test]
fn host_hpf_matches_native_high_pass() {
    let drift: Vec<f32> = (0..64).map(|i| i as f32 * 0.25).collect();
    let mut samples = drift.clone();
    samples[40] += 100.0;
    let channel = run_script(
        include_str!("luau/tests/host_hpf_matches_native_high_pass.luau"),
        &PreprocessHost,
        samples.clone(),
        3,
    )
    .unwrap();

    // Скрипт добавил 0.5 к первому отсчёту поверх фильтра.
    let expected = high_pass(&samples, 9)
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, v)| v + if i == 0 { 0.5 } else { 0.0 })
        .collect::<Vec<f32>>();
    assert_close(&channel.samples.to_f32(), &expected);
    assert_eq!(channel.samples.len(), 64);
    assert_eq!(channel.delay, 3);
}

/// Узкое окно `host.hpf` — ошибка времени выполнения, видимая шагу
/// (`apply` возвращает `Err`), а не молчаливый вырожденный канал.
#[test]
fn host_hpf_rejects_narrow_window() {
    let error = run_script(
        include_str!("luau/tests/host_hpf_rejects_narrow_window.luau"),
        &PreprocessHost,
        vec![1.0, 2.0, 3.0],
        0,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("at least 3 samples"), "{error}");
}

/// Длина кадра меняется между точками: буферы и снимки перестраиваются,
/// значения не смешиваются с прошлым кадром.
#[test]
fn channel_length_change_between_points() {
    let runtime = ScriptRuntime::compile(
        include_str!("luau/tests/channel_length_change_between_points.luau"),
        &PreprocessHost,
    )
    .unwrap();

    let mut frames = ProcessedPoint::from([
        (
            0u64,
            ProcessedFrame::from([(
                0u8,
                ChannelSamples {
                    samples: (vec![1.0, 2.0, 3.0]).into(),
                    delay: 0,
                },
            )]),
        ),
        (
            1,
            ProcessedFrame::from([(
                0u8,
                ChannelSamples {
                    samples: (vec![4.0, 5.0]).into(),
                    delay: 0,
                },
            )]),
        ),
        (
            2,
            ProcessedFrame::from([(
                0u8,
                ChannelSamples {
                    samples: (vec![6.0, 7.0, 8.0, 9.0]).into(),
                    delay: 0,
                },
            )]),
        ),
    ]);
    runtime.apply(&mut frames, None, None).unwrap();

    assert_eq!(frames[&0][&0].samples.to_f32(), vec![-1.0, 2.0, 3.0]);
    assert_eq!(frames[&1][&0].samples.to_f32(), vec![-1.0, 5.0]);
    assert_eq!(frames[&2][&0].samples.to_f32(), vec![-1.0, 7.0, 8.0, 9.0]);
}

/// Канал, снятый с таблицы, не возвращается в кадр. Соседний канал
/// остаётся под своим номером, а не съезжает на место удалённого.
#[test]
fn script_can_remove_channel() {
    let runtime = ScriptRuntime::compile(
        include_str!("luau/tests/script_can_remove_channel.luau"),
        &PreprocessHost,
    )
    .unwrap();
    let mut frames = ProcessedPoint::from([(0u64, two_channels())]);
    runtime.apply(&mut frames, None, None).unwrap();

    assert!(!frames[&0].contains_key(&1));
    assert_eq!(frames[&0][&0].samples.to_f32(), vec![9.0, 2.0]);
}

/// `frame[id] = nil` — то же удаление, что `host.remove`. Тайпчек Luau
/// такое присваивание не пропускает, рантайм — пропускает.
#[test]
fn script_can_drop_channel_by_nil() {
    let runtime =
        ScriptRuntime::compile("return function(frame) frame[1] = nil end", &PreprocessHost)
            .unwrap();
    let mut frames = ProcessedPoint::from([(0u64, two_channels())]);
    runtime.apply(&mut frames, None, None).unwrap();

    assert_eq!(frames[&0].keys().copied().collect::<Vec<_>>(), vec![0]);
}

/// Удаление не протекает в следующий кадр: слот тот же, ключ восстанавливается.
#[test]
fn removed_channel_does_not_leak_into_next_frame() {
    let runtime = ScriptRuntime::compile(
        include_str!("luau/tests/removed_channel_does_not_leak.luau"),
        &PreprocessHost,
    )
    .unwrap();
    let mut first = two_channels();
    set_sample(&mut first, 1, 1.0);
    let mut second = two_channels();
    set_sample(&mut second, 1, 2.0);
    let mut frames = ProcessedPoint::from([(0u64, first), (1, second)]);
    runtime.apply(&mut frames, None, None).unwrap();

    assert!(!frames[&0].contains_key(&1));
    assert_eq!(frames[&1][&1].samples.to_f32(), vec![2.0, 4.0]);
}

/// Номера, которого нет в кадре, `host.remove` не проглатывает.
#[test]
fn host_remove_rejects_missing_channel() {
    let err = run_script(
        include_str!("luau/tests/host_remove_rejects_missing_channel.luau"),
        &PreprocessHost,
        vec![1.0],
        0,
    )
    .unwrap_err();

    assert!(
        err.to_string().contains("channel 3"),
        "unexpected error: {err}"
    );
}

/// След дописывается и не затирает то, что уже лежало. Кадр при этом не меняется.
#[test]
fn host_trace_appends_geometry_and_keeps_existing() {
    use crate::debug_trace::{
        DebugTrace, TraceColor, TraceCurve, TraceHLine, TraceMarker, TraceMarkers, TraceStyle,
        TraceVLine,
    };

    let runtime = ScriptRuntime::compile(
        include_str!("luau/tests/host_trace_appends_geometry.luau"),
        &PreprocessHost,
    )
    .unwrap();
    let mut frames = ProcessedPoint::from([(0u64, two_channels())]);
    let mut trace = DebugTrace::default();
    trace.hline(TraceHLine::new(1.0).named("already"));
    runtime.apply(&mut frames, None, Some(&mut trace)).unwrap();

    assert_eq!(frames[&0][&0].samples.to_f32(), vec![1.0, 2.0]);
    let expected = {
        let mut trace = DebugTrace::default();
        trace.hline(TraceHLine::new(1.0).named("already"));
        trace.curve(
            TraceCurve::new(vec![[0.0, 1.0], [8.0, 2.0]])
                .named("gate")
                .channel(0)
                .style(TraceStyle::Dashed)
                .color(TraceColor::new(1.0, 0.0, 0.0)),
        );
        trace.hline(TraceHLine::new(12.0).named("TRIGGER"));
        trace.vline(
            TraceVLine::new(40.0)
                .named("RESET")
                .style(TraceStyle::Dotted),
        );
        trace.markers(
            TraceMarkers::new(vec![[40.0, 3.5]])
                .named("ev ch #1")
                .channel(0)
                .shape(TraceMarker::Diamond)
                .filled(false),
        );
        trace.log("kept", Some("120".to_owned()));
        trace
    };
    assert_eq!(trace, expected);
}

/// `nil` вместо следа — тот же скрипт, но геометрия никуда не пишется.
#[test]
fn nil_trace_writes_nothing() {
    let channel = run_script(
        include_str!("luau/tests/host_trace_appends_geometry.luau"),
        &PreprocessHost,
        vec![1.0, 2.0],
        0,
    )
    .unwrap();

    assert_eq!(channel.samples.to_f32(), vec![1.0, 2.0]);
}

/// Битая спецификация отклоняется и без следа: ошибка не прячется за nil.
#[test]
fn host_trace_rejects_bad_spec_even_without_trace() {
    let err = run_script(
        "return function(frame, trace) host.hline(trace, { name = 'T' }) end",
        &PreprocessHost,
        vec![1.0],
        0,
    )
    .unwrap_err();

    assert!(
        err.to_string().contains("host.hline"),
        "unexpected error: {err}"
    );
}

/// `message` принимает значение любого типа: оно рендерится в читаемую
/// строку — таблицы без адресов `table: 0x…`, строки внутри в кавычках,
/// порядок именованных ключей фиксированный, циклы обрезаются `...`.
#[test]
fn host_log_renders_message_of_any_type() {
    use crate::debug_trace::DebugTrace;

    let runtime = ScriptRuntime::compile(
        include_str!("luau/tests/host_log_renders_message_values.luau"),
        &PreprocessHost,
    )
    .unwrap();
    let mut frames = ProcessedPoint::from([(0u64, two_channels())]);
    let mut trace = DebugTrace::default();
    runtime.apply(&mut frames, None, Some(&mut trace)).unwrap();

    let stdout = trace.stdout.expect("stdout entries");
    assert_eq!(stdout[0].message, "kept");
    assert!(stdout[0].timestamp.is_none());
    assert_eq!(stdout[1].message, "14.5");
    assert_eq!(stdout[1].timestamp.as_deref(), Some("120"));
    assert_eq!(stdout[2].message, r#"{1, "two", true, {nested = "x"}}"#);
    assert_eq!(stdout[3].message, "{a = 2, b = 1}");

    let cycle = &stdout[4].message;
    assert!(cycle.contains("tag = \"cycle\""), "no cycle body: {cycle}");
    assert!(!cycle.contains("0x"), "rendered as an address: {cycle}");
    assert!(cycle.contains("..."), "cycle is not truncated: {cycle}");

    // Цепочка глубиной 8 обрезается лимитом глубины, а не бюджетом узлов.
    let deep = &stdout[5].message;
    assert_eq!(
        deep,
        "{next = {next = {next = {next = {next = {next = {...}}}}}}}"
    );
}

/// `message` отсутствует — ошибка даже с остальными полями на месте.
#[test]
fn host_log_requires_message() {
    let err = run_script(
        "return function(frame, trace) host.log(trace, { timestamp = '1' }) end",
        &PreprocessHost,
        vec![1.0],
        0,
    )
    .unwrap_err();

    assert!(
        err.to_string().contains("missing field `message`"),
        "unexpected error: {err}"
    );
}

/// Runtime-ошибка скрипта несёт имя чанка и номер строки — только на wasm,
/// где компилятор собран с `debug_level(1)` (lineinfo), а имя чанка задаётся
/// `set_name("preprocess")`; на native lineinfo нет (debug_level 0), и номер
/// строки в тексте ошибки — 0. На wasm этот текст виден в консоли браузера
/// через panic hook (`lua_exception::what`).
#[cfg(target_arch = "wasm32")]
#[test]
fn runtime_error_carries_chunk_name_and_line() {
    let err = run_script(
        "return function(frame)\n  error('boom')\nend",
        &PreprocessHost,
        vec![1.0],
        0,
    )
    .unwrap_err();

    let text = err.to_string();
    assert!(
        text.contains("preprocess:2: boom"),
        "unexpected error: {text}"
    );
}

/// Скрипт может обрезать канал: `commit` пишет ровно `#samples` значений,
/// `read_back` возвращает укороченный кадр.
#[test]
fn script_can_trim_channel() {
    let channel = run_script(
        include_str!("luau/tests/script_can_trim_channel.luau"),
        &PreprocessHost,
        vec![1.0, 2.0, 3.0],
        0,
    )
    .unwrap();

    assert_eq!(channel.samples.to_f32(), vec![1.0, 2.0]);
}

/// `host.refresh` вручную подтягивает буфер в снимок — для host-функций,
/// которые не обновляют снимок сами.
#[test]
fn host_refresh_updates_snapshot() {
    struct RawHost;

    impl ScriptHost for RawHost {
        fn install(&self, lua: &Lua, host: &Table) -> Result<(), ScriptError> {
            host.set(
                "double",
                lua.create_function(|lua, body: Table| {
                    let buffers: Table = lua.named_registry_value(BUFFERS)?;
                    let mut buffer: Buffer = buffers.raw_get(body)?;
                    let mut bytes = buffer.to_vec();
                    for chunk in bytes.as_chunks_mut::<4>().0 {
                        let v = f32::from_le_bytes(*chunk);
                        chunk.copy_from_slice(&(v * 2.0).to_le_bytes());
                    }
                    buffer.write_bytes(0, &bytes);
                    Ok(())
                })?,
            )?;
            Ok(())
        }
    }

    let channel = run_script(
        include_str!("luau/tests/custom_hosts/host_refresh_updates_snapshot.luau"),
        &RawHost,
        vec![1.0, 2.0],
        0,
    )
    .unwrap();

    assert_eq!(channel.samples.to_f32(), vec![102.0, 4.0]);
}

/// Пустой кадр: скрипт получает пустую таблицу, шаг не падает.
#[test]
fn empty_frame_is_passed_through() {
    let runtime = ScriptRuntime::compile(
        include_str!("luau/tests/empty_frame_is_passed_through.luau"),
        &PreprocessHost,
    )
    .unwrap();

    let mut frames = ProcessedPoint::from([(0u64, ProcessedFrame::new())]);
    runtime.apply(&mut frames, None, None).unwrap();

    assert!(frames[&0].is_empty());
}

/// Формы сообщений тайпчека против [`SCRIPT_DEFS`]: на них держится дизайн
/// редактора (Completer из definitions + панель ошибок как signature help).
/// Позитивный кейс заодно валидирует сам definitions-синтаксис.
#[test]
fn defs_typecheck_diagnostics_shapes() {
    let clean = "return function(frame: Frame) host.fir(frame[1], 1, 1, 1) end";
    assert!(check_script(clean).is_empty());

    let cases = [
        (
            "unknown member",
            "return function(frame: Frame) host.firr(frame[1]) end",
        ),
        (
            "zero-arg probe",
            "return function(frame: Frame) host.fir() end",
        ),
        (
            "wrong types",
            "return function(frame: Frame) host.fir(frame[1], \"x\", 1, 2) end",
        ),
        (
            "unknown static_params field",
            "return function(frame: Frame) return static_params.hvv end",
        ),
        (
            "incomplete call (while typing)",
            "return function(frame: Frame) host.fir(",
        ),
    ];
    for (name, source) in cases {
        let diags = check_script(source);
        if diags.is_empty() {
            println!("{name}: unexpectedly OK");
        }
        for d in &diags {
            println!("{name} @ {}:{}: {}", d.line, d.column, d.message);
        }
    }

    // Пустой исходник валиден: редактор стартует без диагностики.
    assert!(check_script("").is_empty());

    // Инвариант 1: опечатка в члене таблицы рендерит в сообщении
    // сигнатуры всех её функций — панель ошибок удваивается как подсказка
    // по API. Имена параметров рендерер теряет (типы остаются).
    let diags = check_script("return function(frame: Frame) host.firr(frame[1]) end");
    assert!(diags.iter().any(|d| {
        d.message
            .contains("fir: (Channel, number, number, number) -> ()")
    }));

    // Инвариант 2: незавершённый вызов во время набора уже даёт
    // arity-подсказку — параллельно с ошибкой парсинга, без паники.
    let diags = check_script("return function(frame: Frame) host.fir(");
    assert!(
        diags
            .iter()
            .any(|d| d.message.contains("expects 4 arguments"))
    );

    // Инвариант 3: синглтон-юнионы `style`/`shape` в defs ловят опечатанные
    // литералы статически; литералы из defs проходят.
    let diags = check_script(
        "return function(frame: Frame) host.curve(nil, { points = {}, style = \"dahsed\" }) end",
    );
    assert!(
        diags.iter().any(|d| d.message.contains("dahsed")),
        "diags: {diags:?}"
    );
    assert!(
        check_script(
            "return function(frame: Frame) host.curve(nil, { points = {}, style = \"dotted\" }) end",
        )
        .is_empty()
    );
    assert!(
        check_script(
            "return function(frame: Frame) host.markers(nil, { points = {}, shape = \"circle\" }) end",
        )
        .is_empty()
    );

    // Стоимость одного вызова (front-end + builtins + defs парсятся каждый
    // раз — переиспользуемый `Checker` definitions не поддерживает):
    // ориентир для частоты проверки в виджете, включая wasm.
    let started = std::time::Instant::now();
    for _ in 0..10 {
        let _ = check_script(clean);
    }
    println!(
        "check_with_definitions: {:.1} ms/call",
        started.elapsed().as_secs_f64() * 100.0 / 10.0
    );
}

#[test]
fn every_script_binding_has_a_doc_comment() {
    let mut documented = false;
    for line in SCRIPT_DEFS.lines().map(str::trim) {
        if !line.is_empty() && !line.starts_with("--") && line != "}" {
            assert!(documented, "Missing Luau documentation for {line}");
        }
        documented = line
            .strip_prefix("---")
            .is_some_and(|doc| !doc.trim().is_empty());
    }
}

/// [`SCRIPT_DEFS`] покрывает host-функции рантайма без пропусков и
/// фантомов: имена собираются интроспекцией VM после `ScriptHost::install`
/// (включая `refresh` прелюдии) и сравниваются с `declare host`.
/// Новая host-функция без строки в definitions ломает этот тест.
#[test]
fn defs_cover_host_functions() {
    let lua = Lua::new();
    let host = lua.create_table();
    PreprocessHost.install(&lua, &host).unwrap();
    // Прелюдия добавляет refresh при отсутствии своей (ScriptRuntime::compile).
    if host.get::<Option<Function>>("refresh").unwrap().is_none() {
        host.set("refresh", lua.create_function(|_, ()| Ok(())).unwrap())
            .unwrap();
    }

    let declared = parse_defs(SCRIPT_DEFS).members_of("host");
    assert_eq!(
        table_keys(&host),
        declared.into_iter().collect::<BTreeSet<String>>()
    );
}

/// [`SCRIPT_DEFS`] покрывает поля `static_params`: ключи таблицы собираются той же
/// сериализацией, которой рантайм выставляет глобал (ScriptRuntime::apply).
/// Новое поле `StaticPointParams` без строки в definitions ломает этот тест.
#[test]
fn defs_cover_point_fields() {
    use crate::types::{Time, second};

    let sample = StaticPointParams {
        hv: 14_000.0,
        start_time: chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc(),
        acquisition_time: Time::new::<second>(30.0),
        frame_len: Time::new::<second>(40.0),
        bad_blocks: BTreeSet::from([3]),
    };
    let lua = Lua::new();
    let point = lua.to_value(&sample).unwrap();
    let table = point.as_table().unwrap();

    let declared = parse_defs(SCRIPT_DEFS).members_of("static_params");
    assert_eq!(
        table_keys(table),
        declared.into_iter().collect::<BTreeSet<String>>()
    );
}

/// Hover-строки реестра — по одной на каждую зарегистрированную
/// операцию, без опечаток: имя извлекается из `host.<имя>(`.
/// `refresh` добавляет прелюдия, но подсказка нужна и для него.
#[test]
fn hover_lines_cover_registered_ops() {
    let lua = Lua::new();
    let host = lua.create_table();
    PreprocessHost.install(&lua, &host).unwrap();
    let mut registered = table_keys(&host);
    registered.insert("refresh".to_owned());

    let mut hovered = BTreeSet::new();
    for line in host_hover_lines() {
        let rest = line
            .strip_prefix("host.")
            .unwrap_or_else(|| panic!("hover без префикса `host.`: {line}"));
        let name = rest.split('(').next().unwrap();
        assert!(hovered.insert(name.to_owned()), "дубль hover: {line}");
    }
    assert_eq!(hovered, registered);
}

/// Прелюдия и все .luau-скрипты `src/script/luau` (кроме `defs.d.luau` —
/// это definitions, не скрипт) и `luau/tests` проходят тайпчек
/// против [`SCRIPT_DEFS`]: каталоги сканируются, ручного списка нет —
/// новый .luau попадает в проверку автоматически. Скрипты кастомных
/// хостов (`host.mark`, `host.double`) живут в `luau/tests/custom_hosts`:
/// их функции вне defs по построению.
#[test]
fn embedded_scripts_typecheck() {
    let base = concat!(env!("CARGO_MANIFEST_DIR"), "/src/script/luau");
    let base = std::path::Path::new(base);
    let mut scripts: Vec<(String, String)> = std::fs::read_dir(base)
        .unwrap()
        .chain(std::fs::read_dir(base.join("tests")).unwrap())
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            // Только файлы верхнего уровня двух каталогов: подкаталоги
            // (custom_hosts) и прочие файлы в проверку не попадают.
            // `defs.d.luau` — definitions, не скрипт.
            if path.extension().is_some_and(|ext| ext == "luau")
                && path.file_stem().unwrap() != "defs.d"
            {
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                Some((name, std::fs::read_to_string(&path).unwrap()))
            } else {
                None
            }
        })
        .collect();
    assert!(!scripts.is_empty(), "скрипты не найдены");
    scripts.sort();

    for (name, source) in scripts {
        let diags = check_script(&source);
        assert!(
            diags.is_empty(),
            "{name}: unexpected diagnostics: {diags:?}"
        );
    }
}

/// Дефолтный скрипт (с аннотацией `frame: Frame`) проходит тайпчек:
/// редактор стартует без диагностики на свежем шаге `+ script`.
#[test]
fn average_script_typechecks() {
    let diags = check_script(AVERAGE_SCRIPT);
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");
}

/// [`typecheck_script`] (гейт worker'а): корректные скрипты
/// проходят; битый синтаксис — `Err` с текстом, без исполнения.
#[test]
fn typecheck_script_reports_errors() {
    use super::typecheck_script;

    assert!(typecheck_script(AVERAGE_SCRIPT).is_ok());

    let Err(text) = typecheck_script("return function(frame") else {
        panic!("broken script must typecheck-fail")
    };
    assert!(text.contains("Expected"), "{text}");
}
