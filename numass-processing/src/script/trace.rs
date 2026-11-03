//! Писатели следа: регистрация `host.curve`/`hline`/`vline`/`markers`/`log`.

use ulua::{Lua, Table};

use super::ScriptError;
use super::fields::{
    field_bool, field_channel, field_color, field_marker, field_points, field_string, field_style,
    require_number,
};
use crate::debug_trace::{TraceColor, TraceStyle};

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

/// Писатели следа. Каждый принимает ту же таблицу, что пришла вторым
/// аргументом скрипта, либо `nil`.
pub(super) fn register_trace(lua: &Lua, host: &Table) -> Result<(), ScriptError> {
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
