//! Скриптовый шаг предобработки на [ulua](https://github.com/webc-site/ulua) (Luau).
//!
//! Скрипт получает кадр таблицей Luau и возвращает обработанные отсчёты.
//! Канал, снятый с таблицы (`host.remove` или `frame[id] = nil`), в кадр
//! не возвращается. Второй аргумент — таблица [`DebugTrace`](crate::debug_trace::DebugTrace)
//! или `nil`: писатели `host.curve`/`hline`/`vline`/`markers`/`log` дописывают
//! геометрию, `nil` ничего не пишет.
//! Канал представлен парой: таблица-снимок `channel.samples`, с которой
//! скрипт работает обычным синтаксисом (`samples[i]`, `#samples`), и скрытый
//! Luau `buffer` того же канала (f32 LE). Рантайм синхронизирует их JIT-циклами
//! прелюдии ([`PRELUDE`]): `snap` перед вызовом скрипта, `commit` после.
//! Тяжёлая математика хоста ([`ScriptHost`]) работает с буфером напрямую,
//! без обхода таблиц, и сама обновляет снимок.
//!
//! [`StaticPointParams`] передаётся глобалом `static_params` (зеркало
//! имени типа): таблица собирается один раз на прогон точки.
//!
//! VM создаётся для каждого вызова шага в потоке, выполнившем этот вызов.

use std::cell::RefCell;

#[cfg(any(feature = "egui", test))]
use ulua::TypeDiagnostic;
use ulua::rt::LuaSerdeExt;
use ulua::{Buffer, Compiler, FromLuaMulti, Function, IntoLua, Lua, Table};

use crate::debug_trace::{DebugTrace, TraceColor, TraceMarker, TraceStyle};
use crate::preprocess::{
    ProcessedFrame, ProcessedPoint, StaticPointParams, emulate_fir, high_pass, moving_average,
};

pub type ScriptError = ulua::Error;

/// Ключ, под которым канал-таблица хранит скрытый буфер.
///
/// Итерация `for _, channel in frame` проходит по кадру, а не по телу канала,
/// поэтому ключ не виден обычным скриптам.
const BUFFER_KEY: &str = "__buffer";

/// Копирует скрытый буфер канала в `Vec<f32>`.
///
/// Для host-функций, которым нужны отсчёты целиком: чтение через `to_vec`
/// стоит ~0.4 нс/отсчёт, в отличие от обхода таблицы (~23 нс/отсчёт).
pub(crate) fn channel_samples(body: &Table) -> Result<Vec<f32>, ScriptError> {
    let buffer: Buffer = body.raw_get(BUFFER_KEY)?;
    Ok(f32_from_bytes(&buffer.to_vec()))
}

/// Записывает `samples` в скрытый буфер канала и обновляет таблицу-снимок.
///
/// Буфер пересоздаётся, если длина изменилась. Снимок обновляется всегда,
/// так что скрипт сразу читает новые значения обычным синтаксисом.
pub(crate) fn set_channel_samples(
    lua: &Lua,
    body: &Table,
    samples: &[f32],
) -> Result<(), ScriptError> {
    let bytes = f32_to_bytes(samples);
    let mut buffer: Buffer = body.raw_get(BUFFER_KEY)?;
    if buffer.len() != bytes.len() {
        buffer = lua.create_buffer_with_capacity(bytes.len())?;
        body.raw_set(BUFFER_KEY, buffer.clone())?;
    }
    buffer.write_bytes(0, &bytes);

    let snap: Function = lua.globals().raw_get("__snap_channel")?;
    snap.call::<()>(body.clone())
}

/// Число из поля таблицы. `None` — поля нет.
///
/// Целое и дробное Luau — разные значения. Оба принимаются: скрипт пишет
/// `channel = id`, а `id` из `pairs` приходит целым.
fn field_number(table: &Table, key: &str) -> Result<Option<f64>, ScriptError> {
    match table.raw_get::<ulua::Value>(key)? {
        ulua::Value::Nil => Ok(None),
        ulua::Value::Integer(value) => Ok(Some(value as f64)),
        ulua::Value::Number(value) => Ok(Some(value)),
        _ => Err(ScriptError::RuntimeError(format!(
            "{key}: expected a number"
        ))),
    }
}

fn require_number(table: &Table, name: &str, key: &str) -> Result<f64, ScriptError> {
    field_number(table, key)?
        .ok_or_else(|| ScriptError::RuntimeError(format!("{name}: missing field `{key}`")))
}

fn field_string(table: &Table, key: &str) -> Result<Option<String>, ScriptError> {
    match table.raw_get::<ulua::Value>(key)? {
        ulua::Value::Nil => Ok(None),
        ulua::Value::String(value) => Ok(Some(value.to_string_lossy())),
        _ => Err(ScriptError::RuntimeError(format!(
            "{key}: expected a string"
        ))),
    }
}

fn field_bool(table: &Table, key: &str) -> Result<Option<bool>, ScriptError> {
    match table.raw_get::<ulua::Value>(key)? {
        ulua::Value::Nil => Ok(None),
        ulua::Value::Boolean(value) => Ok(Some(value)),
        _ => Err(ScriptError::RuntimeError(format!(
            "{key}: expected a boolean"
        ))),
    }
}

/// Канал `0..=255` или отсутствие поля. Дробное и слишком большое — ошибка.
fn field_channel(table: &Table, name: &str) -> Result<Option<u8>, ScriptError> {
    let Some(value) = field_number(table, "channel")? else {
        return Ok(None);
    };
    let channel = value as u64;
    if value < 0.0 || value != channel as f64 || channel > u64::from(u8::MAX) {
        return Err(ScriptError::RuntimeError(format!(
            "{name}: channel {value} is out of 0..=255"
        )));
    }
    Ok(Some(channel as u8))
}

fn field_style(table: &Table, name: &str) -> Result<Option<TraceStyle>, ScriptError> {
    let Some(value) = field_string(table, "style")? else {
        return Ok(None);
    };
    match value.as_str() {
        "solid" => Ok(Some(TraceStyle::Solid)),
        "dashed" => Ok(Some(TraceStyle::Dashed)),
        "dotted" => Ok(Some(TraceStyle::Dotted)),
        _ => Err(ScriptError::RuntimeError(format!(
            "{name}: unknown style `{value}`"
        ))),
    }
}

fn field_marker(table: &Table, name: &str) -> Result<Option<TraceMarker>, ScriptError> {
    let Some(value) = field_string(table, "shape")? else {
        return Ok(None);
    };
    match value.as_str() {
        "diamond" => Ok(Some(TraceMarker::Diamond)),
        "circle" => Ok(Some(TraceMarker::Circle)),
        "square" => Ok(Some(TraceMarker::Square)),
        _ => Err(ScriptError::RuntimeError(format!(
            "{name}: unknown marker `{value}`"
        ))),
    }
}

fn field_color(table: &Table, name: &str) -> Result<Option<TraceColor>, ScriptError> {
    let value: ulua::Value = table.raw_get("color")?;
    let ulua::Value::Table(color) = value else {
        return if value.is_nil() {
            Ok(None)
        } else {
            Err(ScriptError::RuntimeError(format!(
                "{name}: color must be a table {{r, g, b}}"
            )))
        };
    };
    Ok(Some(TraceColor::new(
        require_number(&color, name, "r")? as f32,
        require_number(&color, name, "g")? as f32,
        require_number(&color, name, "b")? as f32,
    )))
}

/// Точки `{{x, y}, ...}`. Пустой список допустим: это валидная геометрия.
fn field_points(table: &Table, name: &str) -> Result<Vec<[f64; 2]>, ScriptError> {
    let value: ulua::Value = table.raw_get("points")?;
    let ulua::Value::Table(points) = value else {
        return Err(ScriptError::RuntimeError(format!(
            "{name}: missing field `points`"
        )));
    };
    let mut parsed = Vec::with_capacity(points.raw_len());
    for index in 1..=points.raw_len() {
        let point: Table = points.raw_get(index)?;
        parsed.push([point_coord(&point, name, 1)?, point_coord(&point, name, 2)?]);
    }
    Ok(parsed)
}

/// Координата точки. Ключ целый: `{0, 1}` в Luau — это `[1] = 0, [2] = 1`.
fn point_coord(point: &Table, name: &str, index: i64) -> Result<f64, ScriptError> {
    match point.raw_get::<ulua::Value>(index)? {
        ulua::Value::Integer(value) => Ok(value as f64),
        ulua::Value::Number(value) => Ok(value),
        _ => Err(ScriptError::RuntimeError(format!(
            "{name}: point[{index}] must be a number"
        ))),
    }
}

/// Дописывает элемент в массив поля следа. Поле создаётся, если его ещё нет.
///
/// `trace == None` — пакетный прогон и любой вызов без следа: запись
/// пропускается, спецификация всё равно проверяется. Разбор — через
/// `raw_get`, не через serde: serde заново входит в VM, а колбэк
/// `host.*` уже внутри неё. На интерпретаторе (wasm) это зависает,
/// и воркер не возвращает ответ.
fn append(lua: &Lua, trace: Option<&Table>, field: &str, value: Table) -> Result<(), ScriptError> {
    let Some(trace) = trace else {
        return Ok(());
    };
    let list: Option<Table> = trace.raw_get(field)?;
    let list = match list {
        Some(list) => list,
        None => {
            let list = lua.create_table();
            trace.raw_set(field, list.clone())?;
            list
        }
    };
    list.push(value)
}

/// Прибавляет `shift` к полю `delay` тела канала.
///
/// Компенсация шагов, укорачивающих сигнал или сдвигающих события
/// (окно FIR); `read_back` вернёт `delay` в кадр.
fn add_delay(body: &Table, shift: i64) -> Result<(), ScriptError> {
    let delay: i64 = body.raw_get("delay")?;
    body.raw_set("delay", delay + shift)
}

/// Распаковывает f32 LE из байтов буфера.
fn f32_from_bytes(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect()
}

/// Упаковывает отсчёты в f32 LE для буфера.
fn f32_to_bytes(samples: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

/// Прелюдия: синхронизация таблицы-снимка и скрытого буфера канала.
///
/// Обоснование Luau-стороны (JIT циклов `buffer.*`) — в шапке файла.
const PRELUDE: &str = include_str!("scripts/prelude.luau");

/// Definitions API скриптов preprocess-шага: типы `static_params`, `host`,
/// кадра и канала. Единственный источник истины для тайпчека ([`check_script`]) и
/// автодополнения ([`completion_words`]); подробности — в шапке
/// `scripts/defs.d.luau`.
#[cfg(any(feature = "egui", test))]
pub(crate) const SCRIPT_DEFS: &str = include_str!("scripts/defs.d.luau");

/// Разобранный [`SCRIPT_DEFS`]: глобалы с членами и объявленные типы.
///
/// Формат контролируется нами (`export type NAME = { ... }`,
/// `declare NAME: { ... }` без вложенных блоков), поэтому хватает
/// построчного сканера; корректность синтаксиса дополнительно проверяет
/// тайпчекер в `defs_typecheck_diagnostics_shapes`.
#[cfg(any(feature = "egui", test))]
#[derive(Debug, Default)]
pub(crate) struct DefsApi {
    /// Глобалы `declare NAME: { ... }` и члены `export type NAME = {`.
    pub(crate) globals: Vec<(String, Vec<String>)>,
    /// Имена `export type NAME = {` (Channel, Frame).
    pub(crate) types: Vec<String>,
}

#[cfg(any(feature = "egui", test))]
impl DefsApi {
    /// Члены глобала по имени (`host`, `static_params`, `Channel`).
    #[cfg(test)]
    pub(crate) fn members_of(&self, global: &str) -> Vec<String> {
        self.globals
            .iter()
            .find(|(name, _)| name == global)
            .map(|(_, members)| members.clone())
            .unwrap_or_default()
    }
}

/// Построчный разбор [`SCRIPT_DEFS`] по контролируемому формату.
#[cfg(any(feature = "egui", test))]
fn parse_defs(defs: &str) -> DefsApi {
    let mut api = DefsApi::default();
    let mut block: Option<(String, Vec<String>)> = None;
    for line in defs.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("export type ") {
            let name = rest.split_once('=').map_or(rest, |(name, _)| name).trim();
            api.types.push(name.to_owned());
            block = Some((name.to_owned(), Vec::new()));
        } else if let Some(rest) = line.strip_prefix("declare ") {
            if let Some((name, _)) = rest.split_once(':') {
                block = Some((name.trim().to_owned(), Vec::new()));
            }
        } else if block.is_some() && line == "}" {
            api.globals.push(block.take().expect("checked is_some"));
        } else if let Some((_, members)) = block.as_mut() {
            // Индексаторы (`[number]: Channel`) и комментарии — не члены.
            if let Some((member, _)) = line.split_once(':') {
                let member = member.trim();
                if !member.is_empty() && !member.starts_with('[') && !member.starts_with("--") {
                    members.push(member.to_owned());
                }
            }
        }
    }
    api
}

/// Слова автодополнения редактора скриптов.
///
/// Механически извлекаются из [`SCRIPT_DEFS`]: члены `host`/`static_params`/
/// extern-типов и сами имена. Bare-имена, а не
/// `host.fir`: Completer egui_code_editor достраивает слово по префиксу от
/// последнего не-словесного символа, так что после `host.` вводится `f`.
#[cfg(feature = "egui")]
pub(crate) fn completion_words() -> &'static [String] {
    static WORDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    WORDS.get_or_init(|| {
        let api = parse_defs(SCRIPT_DEFS);
        let mut words = api.types.clone();
        for (name, members) in &api.globals {
            words.push(name.clone());
            words.extend(members.iter().cloned());
        }
        words.sort_unstable();
        words.dedup();
        words
    })
}

/// Тайпчек исходника против [`SCRIPT_DEFS`].
///
/// Пустой результат — ошибок нет. Сообщения несут подсказки по сигнатурам
/// host-функций (рендер всей таблицы при опечатке, arity при незавершённом
/// вызове) — см. тест `defs_typecheck_diagnostics_shapes`.
#[cfg(any(feature = "egui", test))]
pub(crate) fn check_script(source: &str) -> Vec<TypeDiagnostic> {
    ulua::check_with_definitions(source, SCRIPT_DEFS)
        .err()
        .unwrap_or_default()
}

/// Тайпчек-гейт для рантайма: `Err` с текстом диагностик, без исполнения скрипта.
///
/// Worker `script-worker` прогоняет это до исполнения: ошибки типов/аргументов
/// (не-выражающиеся в синтаксисе) возвращаются текстом, а не trap'ом worker'а.
#[cfg(any(feature = "egui", test))]
pub fn typecheck_script(source: &str) -> Result<(), String> {
    let diagnostics = check_script(source);
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics
            .iter()
            .map(|d| d.to_string())
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

/// Набор функций, доступных скрипту через глобал `host`.
///
/// [`install`](ScriptHost::install) вызывается один раз при сборке VM.
/// Реализация регистрирует тяжёлую математику, свёртки, отрисовку графиков
/// и прочие операции, которые не выражаются циклом Luau. Сам шаг про имена
/// этих функций ничего не знает. Как добавить функцию —
/// [ADR 0005](../../docs/adr/0005-embedded-scripting.md) (рецепт, контракт, грабли).
pub trait ScriptHost {
    fn install(&self, lua: &Lua, host: &Table) -> Result<(), ScriptError>;
}

/// Хост шага предобработки.
///
/// Не хранит состояния: таблица `host` принадлежит одной VM. Состав задаётся
/// реестром [`preprocess_host_ops`]: одна операция — один блок [`ChannelOp`]
/// плюс строка в списке.
#[derive(Clone, Copy, Debug, Default)]
pub struct PreprocessHost;

/// Канальная host-операция реестра [`PreprocessHost`]: имя, параметры и
/// правило `delay` — одним блоком рядом с математикой.
///
/// `run` получает отсчёты целиком (копия скрытого буфера), скелетон
/// «буфер → математика → буфер + снимок» общий — [`register_channel_op`].
/// Некорректные параметры — `Err(String)` с именем и ограничением: сообщение
/// станет runtime-ошибкой Luau. Hover-подсказка задаётся строкой в списке
/// [`preprocess_host_ops`].
trait ChannelOp {
    /// Имя в таблице `host`.
    const NAME: &'static str;
    /// Параметры после канала: кортеж `u16` (конвенция `host.fir`).
    type Args: FromLuaMulti;
    fn run(samples: &[f32], args: &Self::Args) -> Result<Vec<f32>, String>;
    /// Сдвиг `delay` канала после операции; 0 — не менять.
    fn delay_shift(args: &Self::Args) -> i64;
}

/// Скелетон регистрации: буфер → математика → буфер + снимок → `delay`.
fn register_channel_op<Op: ChannelOp + 'static>(
    lua: &Lua,
    host: &Table,
) -> Result<(), ScriptError> {
    host.set(
        Op::NAME,
        lua.create_function(|lua, (body, args): (Table, Op::Args)| {
            let samples = channel_samples(&body)?;
            let filtered = Op::run(&samples, &args).map_err(ScriptError::RuntimeError)?;
            set_channel_samples(lua, &body, &filtered)?;
            let shift = Op::delay_shift(&args);
            if shift != 0 {
                add_delay(&body, shift)?;
            }
            Ok(())
        })?,
    )
}

/// FIR с окном `left × center × right` — аналог `PreprocessStep::Fir`;
/// `emulate_fir` укорачивает сигнал на `width - 1` отсчётов.
struct FirOp;
impl ChannelOp for FirOp {
    const NAME: &'static str = "fir";
    type Args = (u16, u16, u16);
    fn run(samples: &[f32], &(left, center, right): &Self::Args) -> Result<Vec<f32>, String> {
        Ok(emulate_fir(
            samples,
            usize::from(right),
            usize::from(center),
            usize::from(left),
        ))
    }
    fn delay_shift(&(left, center, right): &Self::Args) -> i64 {
        i64::from(left + center + right)
    }
}

/// Скользящее среднее ширины `width` — фильтр низких частот: то же окно,
/// что у `PreprocessStep::Fir` только справа (`right = width`), поэтому
/// длина и `delay` меняются так же.
struct LpfOp;
impl ChannelOp for LpfOp {
    const NAME: &'static str = "lpf";
    type Args = (u16,);
    fn run(samples: &[f32], &(width,): &Self::Args) -> Result<Vec<f32>, String> {
        Ok(moving_average(samples, usize::from(width)))
    }
    fn delay_shift(&(width,): &Self::Args) -> i64 {
        i64::from(width)
    }
}

/// Отсчёт минус среднее по окрестности — фильтр высоких частот. Окно
/// центрировано: длина и `delay` канала не меняются, дрейф базовой линии
/// уходит, положение событий сохраняется.
struct HpfOp;
impl ChannelOp for HpfOp {
    const NAME: &'static str = "hpf";
    type Args = (u16,);
    fn run(samples: &[f32], &(width,): &Self::Args) -> Result<Vec<f32>, String> {
        high_pass(samples, usize::from(width))
    }
    fn delay_shift(_: &Self::Args) -> i64 {
        0
    }
}

/// `host.remove(frame, id)`: `frame[id] = nil`.
///
/// Прямое присваивание nil индексатору `Frame` не проходит тайпчек Luau,
/// поэтому удаление идёт функцией. Канала с таким номером нет — runtime-ошибка,
/// молчаливый пропуск скрыл бы опечатку номера. `read_back` видит отсутствие
/// ключа и выкидывает канал из кадра.
fn register_remove(lua: &Lua, host: &Table) -> Result<(), ScriptError> {
    host.set(
        "remove",
        lua.create_function(|_, (frame, id): (Table, u8)| {
            let present: ulua::Value = frame.raw_get(i64::from(id))?;
            if present.is_nil() {
                return Err(ScriptError::RuntimeError(format!(
                    "host.remove: channel {id} is not in the frame"
                )));
            }
            frame.raw_set(i64::from(id), ulua::Nil)
        })?,
    )
}

type LineFields = (
    Option<String>,
    Option<u8>,
    Option<TraceStyle>,
    Option<TraceColor>,
);

fn shared(spec: &Table, name: &str) -> Result<LineFields, ScriptError> {
    Ok((
        field_string(spec, "name")?,
        field_channel(spec, name)?,
        field_style(spec, name)?,
        field_color(spec, name)?,
    ))
}

/// Писатели следа. Каждый принимает ту же таблицу, что пришла вторым
/// аргументом скрипта, либо `nil`.
fn register_trace(lua: &Lua, host: &Table) -> Result<(), ScriptError> {
    host.set(
        "curve",
        lua.create_function(|lua, (trace, spec): (Option<Table>, Table)| {
            let _ = shared(&spec, "host.curve")?;
            let _ = field_points(&spec, "host.curve")?;
            // Проверенная таблица, не сериализованная структура: serde внутри
            // колбэка снова входит в VM.
            append(lua, trace.as_ref(), "curves", spec)
        })?,
    )?;
    host.set(
        "hline",
        lua.create_function(|lua, (trace, spec): (Option<Table>, Table)| {
            let _ = shared(&spec, "host.hline")?;
            let _ = require_number(&spec, "host.hline", "y")?;
            append(lua, trace.as_ref(), "hlines", spec)
        })?,
    )?;
    host.set(
        "vline",
        lua.create_function(|lua, (trace, spec): (Option<Table>, Table)| {
            let _ = shared(&spec, "host.vline")?;
            let _ = require_number(&spec, "host.vline", "x")?;
            append(lua, trace.as_ref(), "vlines", spec)
        })?,
    )?;
    host.set(
        "markers",
        lua.create_function(|lua, (trace, spec): (Option<Table>, Table)| {
            let _ = field_channel(&spec, "host.markers")?;
            let _ = field_marker(&spec, "host.markers")?;
            let _ = field_bool(&spec, "filled")?;
            let _ = field_color(&spec, "host.markers")?;
            let _ = field_points(&spec, "host.markers")?;
            append(lua, trace.as_ref(), "markers", spec)
        })?,
    )?;
    host.set(
        "log",
        lua.create_function(|lua, (trace, spec): (Option<Table>, Table)| {
            if field_string(&spec, "message")?.is_none() {
                return Err(ScriptError::RuntimeError(
                    "host.log: missing field `message`".to_owned(),
                ));
            }
            let _ = field_string(&spec, "timestamp")?;
            append(lua, trace.as_ref(), "stdout", spec)
        })?,
    )?;
    Ok(())
}

/// Реестр [`PreprocessHost`]: единственный список операций — из него
/// генерируются `install` и hover-подсказки редактора, рассинхрон
/// невозможен. Операция вне схемы «канал → канал» (например, FFT со
/// спектром на выходе) регистрируется в `install` вручную через `host.set`.
macro_rules! preprocess_host_ops {
    ($($op:ident => $hover:literal),* $(,)?) => {
        impl ScriptHost for PreprocessHost {
            fn install(&self, lua: &Lua, host: &Table) -> Result<(), ScriptError> {
                $( register_channel_op::<$op>(lua, host)?; )*
                // Вне схемы «канал → канал»: кадр и след, не буфер отсчётов.
                register_remove(lua, host)?;
                register_trace(lua, host)?;
                Ok(())
            }
        }

        /// Hover-строки host-функций для подсказки редактора (widgets.rs).
        #[cfg(any(feature = "egui", test))]
        pub(crate) fn host_hover_lines() -> &'static [&'static str] {
            &[
                $($hover,)*
                "host.remove(frame, id) — убрать канал из кадра (то же, что frame[id] = nil)",
                "host.curve(trace, curve) — кривая в отладочный след; nil ничего не пишет",
                "host.hline(trace, line) — горизонталь в след",
                "host.vline(trace, line) — вертикаль в след",
                "host.markers(trace, markers) — маркеры в след",
                "host.log(trace, entry) — строка stdout следа",
            ]
        }
    };
}
preprocess_host_ops! {
    FirOp => "host.fir(channel, left, center, right) — FIR, аналог PreprocessStep::Fir",
    LpfOp => "host.lpf(channel, width) — скользящее среднее (низкие частоты)",
    HpfOp => "host.hpf(channel, width) — вычитает локальное среднее (высокие частоты, width >= 3)",
}

/// Канал одного кадра: таблицы и скрытый буфер, переиспользуемые между кадрами.
///
/// Длина кадра в точке постоянна, поэтому буфер выделяется один раз, а на
/// каждом кадре перезаписывается. `snap`/`commit` переносят значения между
/// буфером и таблицей-снимком.
struct ChannelScratch {
    /// Номер канала в кадре. Слот ищется по нему, а не по позиции:
    /// скрипт может убрать канал из середины таблицы.
    id: u8,
    body: Table,
    samples: Table,
}

/// Скомпилированный скрипт и VM, в которой он выполняется.
///
/// `Lua` не реализует `Send`, поэтому рантайм используется только в потоке,
/// создавшем шаг.
pub struct ScriptRuntime {
    lua: Lua,
    /// `function(frame)`, возвращённая скриптом.
    process: Function,
    /// `snap_channel(body)` из прелюдии: буфер -> таблица.
    snap: Function,
    /// `commit_channel(body)` из прелюдии: таблица -> буфер.
    commit: Function,
    /// Таблицы первого кадра. Между кадрами не пересоздаются.
    scratch: RefCell<Option<(Table, Vec<ChannelScratch>)>>,
}

impl ScriptRuntime {
    /// Компилирует `source` на максимальном уровне оптимизации Luau.
    ///
    /// Скрипт обязан вернуть `function(frame)`. Второй аргумент, если скрипт
    /// его принимает, — таблица [`DebugTrace`] или `nil`. До вызова хост
    /// выставляет глобалы:
    /// - `static_params` — таблица из [`StaticPointParams`] или `nil`;
    /// - `host` — таблица функций [`ScriptHost`]; прелюдия добавляет в неё
    ///   `refresh(ch)` (буфер -> снимок), если хост не определил свою.
    pub fn compile(source: &str, host: &dyn ScriptHost) -> Result<Self, ScriptError> {
        let lua = Lua::new();
        // JIT доступен только на native A64/x64 при включённой фиче.
        // Если он недоступен, используется интерпретатор.
        #[cfg(all(
            not(target_arch = "wasm32"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        {
            let _ = lua.enable_jit(true);
        }

        // Уровень 2 — максимум оптимизации компилятора Luau.
        // Отладочная информация и покрытие увеличивают байткод.
        let compiler = Compiler::new()
            .set_optimization_level(2)
            .set_debug_level(0)
            .set_coverage_level(0)
            .set_type_info_level(0);
        lua.set_compiler(compiler.clone());

        let host_table = lua.create_table();
        host.install(&lua, &host_table)?;

        let prelude: Table = lua
            .load(PRELUDE)
            .set_name("prelude")
            .set_compiler(compiler.clone())
            .eval()?;
        let snap: Function = prelude.get("snap_channel")?;
        let commit: Function = prelude.get("commit_channel")?;
        if host_table.get::<Option<Function>>("refresh")?.is_none() {
            host_table.set("refresh", prelude.get::<Function>("refresh")?)?;
        }
        // Хост-функции вызывают snap после записи в буфер.
        lua.globals().raw_set("__snap_channel", snap.clone())?;

        lua.globals().set("host", host_table)?;

        let process: Function = lua
            .load(source)
            .set_name("preprocess")
            .set_compiler(compiler)
            .eval()?;

        Ok(Self {
            lua,
            process,
            snap,
            commit,
            scratch: RefCell::new(None),
        })
    }

    /// Выполняет скрипт для каждого кадра точки.
    ///
    /// Таблица `static_params` собирается один раз на вызов. Отсчёты кадра
    /// записываются в буферы рантайма, копируются в таблицы-снимки, а после
    /// вызова `commit` переносит правки скрипта обратно в буферы. Канал,
    /// удалённый из таблицы кадра, не возвращается в кадр.
    ///
    /// `trace` — как словарь Python: `Some` передаётся скрипту таблицей и
    /// читается обратно заполненным, `None` приходит в скрипт как `nil` и
    /// ничего не пишет. След — один кадр: несколько кадров в один
    /// [`DebugTrace`] не передаются (вьюер считает открытый кадр отдельно).
    /// Уже лежащая геометрия сохраняется.
    pub fn apply(
        &self,
        frames: &mut ProcessedPoint,
        point: Option<&StaticPointParams>,
        trace: Option<&mut DebugTrace>,
    ) -> Result<(), ScriptError> {
        let point: ulua::Value = match point {
            Some(point) => self.lua.to_value(point)?,
            None => ulua::Nil.into_lua(&self.lua)?,
        };
        self.lua.globals().set("static_params", point)?;

        // Снимок следа живёт всю точку: кадры дописывают в одну таблицу.
        let mut trace_table = None;
        if let Some(trace) = trace.as_ref() {
            trace_table = Some(self.lua.to_value(*trace)?.as_table().cloned());
        }

        for frame in frames.values_mut() {
            let table = self.fill(frame)?;
            let trace_arg: ulua::Value = match &trace_table {
                Some(Some(trace)) => trace.clone().into_lua(&self.lua)?,
                _ => ulua::Nil.into_lua(&self.lua)?,
            };
            self.process.call::<()>((table, trace_arg))?;
            self.read_back(frame)?;
        }

        if let (Some(trace), Some(Some(table))) = (trace, trace_table) {
            *trace = self.lua.from_value(ulua::Value::Table(table))?;
        }
        Ok(())
    }

    fn fill(&self, frame: &ProcessedFrame) -> Result<Table, ScriptError> {
        let mut scratch = self.scratch.borrow_mut();
        let (table, channels) = scratch.get_or_insert_with(|| {
            (
                self.lua.create_table_with_capacity(frame.len() + 1, 1),
                Vec::with_capacity(frame.len()),
            )
        });

        // Состав каналов, а не только число: кадр с тем же числом, но другими
        // номерами, иначе связался бы не с тем слотом.
        let same = channels.len() == frame.len()
            && channels
                .iter()
                .zip(frame.keys())
                .all(|(slot, id)| slot.id == *id);
        if !same {
            channels.clear();
            table.clear()?;
            for (id, channel) in frame {
                let buffer = self
                    .lua
                    .create_buffer_with_capacity(channel.samples.len() * 4)?;
                let samples = self
                    .lua
                    .create_table_with_capacity(channel.samples.len(), 0);
                let body = self.lua.create_table_with_capacity(0, 3);
                body.raw_set("samples", samples.clone())?;
                body.raw_set(BUFFER_KEY, buffer.clone())?;
                table.raw_set(i64::from(*id), body.clone())?;
                channels.push(ChannelScratch {
                    id: *id,
                    body,
                    samples,
                });
            }
        }

        for (slot, (_, channel)) in channels.iter_mut().zip(frame) {
            // Предыдущий кадр мог убрать ключ. Слот тот же, ключ возвращается.
            table.raw_set(i64::from(slot.id), slot.body.clone())?;
            slot.body.raw_set("delay", channel.delay)?;
            // Буфер живёт в теле канала: host-функции могут заменить его
            // (например, `host.fir` укорачивает сигнал).
            let mut buffer: Buffer = slot.body.raw_get(BUFFER_KEY)?;
            // Длина кадра изменилась между точками: буфер выделяется заново.
            if buffer.len() != channel.samples.len() * 4 {
                let fresh = self
                    .lua
                    .create_buffer_with_capacity(channel.samples.len() * 4)?;
                slot.body.raw_set(BUFFER_KEY, fresh.clone())?;
                buffer = fresh;
            }
            buffer.write_bytes(0, &f32_to_bytes(&channel.samples));

            // Буфер -> таблица-снимок: скрипт видит обычную таблицу.
            self.snap.call::<()>((slot.body.clone(),))?;
        }
        Ok(table.clone())
    }

    fn read_back(&self, frame: &mut ProcessedFrame) -> Result<(), ScriptError> {
        let scratch = self.scratch.borrow();
        let Some((table, channels)) = scratch.as_ref() else {
            return Ok(());
        };
        let mut removed = Vec::new();
        for slot in channels {
            // Удаление — отсутствие ключа, а не позиция в векторе слотов:
            // канал из середины кадра не сдвинет остальные.
            let body: Option<Table> = table.raw_get(i64::from(slot.id))?;
            let Some(body) = body else {
                removed.push(slot.id);
                continue;
            };
            let Some(channel) = frame.get_mut(&slot.id) else {
                continue;
            };
            channel.delay = body.raw_get::<i64>("delay")?.max(0) as usize;
            // Таблица -> буфер: правки скрипта и host-функций попадают
            // в отсчёты кадра.
            self.commit.call::<()>((body.clone(),))?;
            let len = slot.samples.raw_len();
            let buffer: Buffer = body.raw_get(BUFFER_KEY)?;
            channel.samples = f32_from_bytes(&buffer.to_vec())
                .into_iter()
                .take(len)
                .collect();
        }
        for id in removed {
            frame.remove(&id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        collections::{BTreeMap, BTreeSet},
        rc::Rc,
    };

    use super::*;
    use crate::preprocess::{AVERAGE_SCRIPT, ChannelSamples};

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
        let mut frames = BTreeMap::from([(
            0u64,
            BTreeMap::from([(0u8, ChannelSamples { samples, delay })]),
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

    fn two_channels() -> ProcessedFrame {
        BTreeMap::from([
            (
                0u8,
                ChannelSamples {
                    samples: vec![1.0, 2.0],
                    delay: 0,
                },
            ),
            (
                1,
                ChannelSamples {
                    samples: vec![3.0, 4.0],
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
            include_str!("scripts/tests/custom_hosts/host_is_installed_once_per_vm.luau"),
            &host,
        )
        .unwrap();

        let channel = || ChannelSamples {
            samples: vec![1.0, 2.0],
            delay: 0,
        };
        let mut frames = BTreeMap::from([
            (0u64, BTreeMap::from([(0u8, channel())])),
            (1, BTreeMap::from([(0u8, channel())])),
        ]);
        runtime.apply(&mut frames, None, None).unwrap();

        assert_eq!(host.installs.get(), 1);
        assert_eq!(host.calls.get(), 2);
        assert_eq!(frames[&0][&0].samples[0], 7.0);
        assert_eq!(frames[&1][&0].samples[0], 7.0);
    }

    /// Скрипт продолжает работать с таблицей после host-операции: `host.fir`
    /// обновляет снимок сам, без ручного `refresh`.
    #[test]
    fn host_fir_refreshes_snapshot() {
        let samples: Vec<f32> = (0..16).map(|i| i as f32).collect();
        let channel = run_script(
            include_str!("scripts/tests/host_fir_refreshes_snapshot.luau"),
            &PreprocessHost,
            samples.clone(),
            0,
        )
        .unwrap();

        let expected: Vec<f32> = emulate_fir(&samples, 1, 0, 1)
            .iter()
            .map(|v| v * 2.0)
            .collect();
        assert_eq!(channel.samples, expected);
        // `host.fir` увеличивает delay на ширину окна, как `PreprocessStep::Fir`.
        assert_eq!(channel.delay, 2);
    }

    /// `host.fir` без последующих правок даёт те же числа, что нативный FIR.
    #[test]
    fn host_fir_matches_native_fir() {
        let samples: Vec<f32> = (0..64).map(|i| (i * 7 % 23) as f32 - 11.0).collect();
        let channel = run_script(
            include_str!("scripts/tests/host_fir_matches_native_fir.luau"),
            &PreprocessHost,
            samples.clone(),
            3,
        )
        .unwrap();

        assert_eq!(channel.samples, emulate_fir(&samples, 6, 15, 6));
        assert_eq!(channel.delay, 3 + 27);
    }

    /// `host.lpf` — скользящее среднее: те же числа, что у нативной
    /// [`moving_average`], `delay` растёт на ширину окна.
    #[test]
    fn host_lpf_matches_native_moving_average() {
        let samples: Vec<f32> = (0..48).map(|i| (i * 11 % 29) as f32 - 14.0).collect();
        let channel = run_script(
            include_str!("scripts/tests/host_lpf_matches_native_moving_average.luau"),
            &PreprocessHost,
            samples.clone(),
            3,
        )
        .unwrap();

        assert_eq!(channel.samples, moving_average(&samples, 8));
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
            include_str!("scripts/tests/host_hpf_matches_native_high_pass.luau"),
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
        assert_eq!(channel.samples, expected);
        assert_eq!(channel.samples.len(), 64);
        assert_eq!(channel.delay, 3);
    }

    /// Узкое окно `host.hpf` — ошибка времени выполнения, видимая шагу
    /// (`apply` возвращает `Err`), а не молчаливый вырожденный канал.
    #[test]
    fn host_hpf_rejects_narrow_window() {
        let error = run_script(
            include_str!("scripts/tests/host_hpf_rejects_narrow_window.luau"),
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
            include_str!("scripts/tests/channel_length_change_between_points.luau"),
            &PreprocessHost,
        )
        .unwrap();

        let mut frames = BTreeMap::from([
            (
                0u64,
                BTreeMap::from([(
                    0u8,
                    ChannelSamples {
                        samples: vec![1.0, 2.0, 3.0],
                        delay: 0,
                    },
                )]),
            ),
            (
                1,
                BTreeMap::from([(
                    0u8,
                    ChannelSamples {
                        samples: vec![4.0, 5.0],
                        delay: 0,
                    },
                )]),
            ),
            (
                2,
                BTreeMap::from([(
                    0u8,
                    ChannelSamples {
                        samples: vec![6.0, 7.0, 8.0, 9.0],
                        delay: 0,
                    },
                )]),
            ),
        ]);
        runtime.apply(&mut frames, None, None).unwrap();

        assert_eq!(frames[&0][&0].samples, vec![-1.0, 2.0, 3.0]);
        assert_eq!(frames[&1][&0].samples, vec![-1.0, 5.0]);
        assert_eq!(frames[&2][&0].samples, vec![-1.0, 7.0, 8.0, 9.0]);
    }

    /// Канал, снятый с таблицы, не возвращается в кадр. Соседний канал
    /// остаётся под своим номером, а не съезжает на место удалённого.
    #[test]
    fn script_can_remove_channel() {
        let runtime = ScriptRuntime::compile(
            include_str!("scripts/tests/script_can_remove_channel.luau"),
            &PreprocessHost,
        )
        .unwrap();
        let mut frames = BTreeMap::from([(0u64, two_channels())]);
        runtime.apply(&mut frames, None, None).unwrap();

        assert!(!frames[&0].contains_key(&1));
        assert_eq!(frames[&0][&0].samples, vec![9.0, 2.0]);
    }

    /// `frame[id] = nil` — то же удаление, что `host.remove`. Тайпчек Luau
    /// такое присваивание не пропускает, рантайм — пропускает.
    #[test]
    fn script_can_drop_channel_by_nil() {
        let runtime =
            ScriptRuntime::compile("return function(frame) frame[1] = nil end", &PreprocessHost)
                .unwrap();
        let mut frames = BTreeMap::from([(0u64, two_channels())]);
        runtime.apply(&mut frames, None, None).unwrap();

        assert_eq!(frames[&0].keys().copied().collect::<Vec<_>>(), vec![0]);
    }

    /// Удаление не протекает в следующий кадр: слот тот же, ключ восстанавливается.
    #[test]
    fn removed_channel_does_not_leak_into_next_frame() {
        let runtime = ScriptRuntime::compile(
            include_str!("scripts/tests/removed_channel_does_not_leak.luau"),
            &PreprocessHost,
        )
        .unwrap();
        let mut first = two_channels();
        first.get_mut(&1).unwrap().samples[0] = 1.0;
        let mut second = two_channels();
        second.get_mut(&1).unwrap().samples[0] = 2.0;
        let mut frames = BTreeMap::from([(0u64, first), (1, second)]);
        runtime.apply(&mut frames, None, None).unwrap();

        assert!(!frames[&0].contains_key(&1));
        assert_eq!(frames[&1][&1].samples, vec![2.0, 4.0]);
    }

    /// Номера, которого нет в кадре, `host.remove` не проглатывает.
    #[test]
    fn host_remove_rejects_missing_channel() {
        let err = run_script(
            include_str!("scripts/tests/host_remove_rejects_missing_channel.luau"),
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
            include_str!("scripts/tests/host_trace_appends_geometry.luau"),
            &PreprocessHost,
        )
        .unwrap();
        let mut frames = BTreeMap::from([(0u64, two_channels())]);
        let mut trace = DebugTrace::default();
        trace.hline(TraceHLine::new(1.0).named("already"));
        runtime.apply(&mut frames, None, Some(&mut trace)).unwrap();

        assert_eq!(frames[&0][&0].samples, vec![1.0, 2.0]);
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
            include_str!("scripts/tests/host_trace_appends_geometry.luau"),
            &PreprocessHost,
            vec![1.0, 2.0],
            0,
        )
        .unwrap();

        assert_eq!(channel.samples, vec![1.0, 2.0]);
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

    /// Скрипт может обрезать канал: `commit` пишет ровно `#samples` значений,
    /// `read_back` возвращает укороченный кадр.
    #[test]
    fn script_can_trim_channel() {
        let channel = run_script(
            include_str!("scripts/tests/script_can_trim_channel.luau"),
            &PreprocessHost,
            vec![1.0, 2.0, 3.0],
            0,
        )
        .unwrap();

        assert_eq!(channel.samples, vec![1.0, 2.0]);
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
                    lua.create_function(|_, body: Table| {
                        let mut buffer: Buffer = body.raw_get(BUFFER_KEY)?;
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
            include_str!("scripts/tests/custom_hosts/host_refresh_updates_snapshot.luau"),
            &RawHost,
            vec![1.0, 2.0],
            0,
        )
        .unwrap();

        assert_eq!(channel.samples, vec![102.0, 4.0]);
    }

    /// Пустой кадр: скрипт получает пустую таблицу, шаг не падает.
    #[test]
    fn empty_frame_is_passed_through() {
        let runtime = ScriptRuntime::compile(
            include_str!("scripts/tests/empty_frame_is_passed_through.luau"),
            &PreprocessHost,
        )
        .unwrap();

        let mut frames = BTreeMap::from([(0u64, BTreeMap::<u8, ChannelSamples>::new())]);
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
    /// `refresh` ставит прелюдия, его строка в widgets.rs статическая.
    #[test]
    fn hover_lines_cover_registered_ops() {
        let lua = Lua::new();
        let host = lua.create_table();
        PreprocessHost.install(&lua, &host).unwrap();
        let mut registered = table_keys(&host);
        registered.remove("refresh");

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

    /// Прелюдия и все .luau-скрипты `src/scripts` (кроме `defs.d.luau` —
    /// это definitions, не скрипт) и `src/scripts/tests` проходят тайпчек
    /// против [`SCRIPT_DEFS`]: каталоги сканируются, ручного списка нет —
    /// новый .luau попадает в проверку автоматически. Скрипты кастомных
    /// хостов (`host.mark`, `host.double`) живут в `scripts/tests/custom_hosts`:
    /// их функции вне defs по построению.
    #[test]
    fn embedded_scripts_typecheck() {
        let base = concat!(env!("CARGO_MANIFEST_DIR"), "/src/scripts");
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

    /// [`typecheck_script`] (гейт script-worker'а): корректные скрипты
    /// проходят; битый синтаксис — `Err` с текстом, без исполнения.
    #[cfg(feature = "egui")]
    #[test]
    fn typecheck_script_reports_errors() {
        assert!(typecheck_script(AVERAGE_SCRIPT).is_ok());

        let Err(text) = typecheck_script("return function(frame") else {
            panic!("broken script must typecheck-fail")
        };
        assert!(text.contains("Expected"), "{text}");
    }
}
