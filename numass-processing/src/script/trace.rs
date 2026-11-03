//! Писатели следа: регистрация `host.curve`/`hline`/`vline`/`markers`/`log`.

use ulua::{Function, Lua, Table};

use super::ScriptError;
use super::fields::{
    field_bool, field_channel, field_color, field_marker, field_points, field_string, field_style,
    require_number,
};

/// Общие поля спецификации следа: `name`, `channel`, `style`, `color`.
fn check_shared(spec: &Table, name: &str) -> Result<(), ScriptError> {
    field_string(spec, "name")?;
    field_channel(spec, name)?;
    field_style(spec, name)?;
    field_color(spec, name)?;
    Ok(())
}

/// Валидация спецификаций: только проверка, значения не читаются.
fn check_curve_spec(spec: &Table, name: &str) -> Result<(), ScriptError> {
    check_shared(spec, name)?;
    field_points(spec, name)?;
    Ok(())
}

fn check_hline_spec(spec: &Table, name: &str) -> Result<(), ScriptError> {
    check_shared(spec, name)?;
    require_number(spec, name, "y")?;
    Ok(())
}

fn check_vline_spec(spec: &Table, name: &str) -> Result<(), ScriptError> {
    check_shared(spec, name)?;
    require_number(spec, name, "x")?;
    Ok(())
}

fn check_markers_spec(spec: &Table, name: &str) -> Result<(), ScriptError> {
    field_channel(spec, name)?;
    field_marker(spec, name)?;
    field_bool(spec, "filled")?;
    field_color(spec, name)?;
    field_points(spec, name)?;
    Ok(())
}

fn check_log_spec(spec: &Table, name: &str) -> Result<(), ScriptError> {
    if field_string(spec, "message")?.is_none() {
        return Err(ScriptError::RuntimeError(format!(
            "{name}: missing field `message`"
        )));
    }
    field_string(spec, "timestamp")?;
    Ok(())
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

/// Собирает писателя: валидация спецификации и дописывание её в след.
///
/// Спецификация кладётся проверенной таблицей, не через serde: serde
/// внутри колбэка заново входит в VM (подробно у [`append`]).
fn trace_writer(
    lua: &Lua,
    field: &'static str,
    name: &'static str,
    validate: fn(&Table, &str) -> Result<(), ScriptError>,
) -> Result<Function, ScriptError> {
    lua.create_function(move |lua, (trace, spec): (Option<Table>, Table)| {
        validate(&spec, name)?;
        append(lua, trace.as_ref(), field, spec)
    })
}

/// Писатели следа. Каждый принимает ту же таблицу, что пришла вторым
/// аргументом скрипта, либо `nil`.
pub(super) fn register_trace(lua: &Lua, host: &Table) -> Result<(), ScriptError> {
    host.set(
        "curve",
        trace_writer(lua, "curves", "host.curve", check_curve_spec)?,
    )?;
    host.set(
        "hline",
        trace_writer(lua, "hlines", "host.hline", check_hline_spec)?,
    )?;
    host.set(
        "vline",
        trace_writer(lua, "vlines", "host.vline", check_vline_spec)?,
    )?;
    host.set(
        "markers",
        trace_writer(lua, "markers", "host.markers", check_markers_spec)?,
    )?;
    host.set(
        "log",
        trace_writer(lua, "stdout", "host.log", check_log_spec)?,
    )?;
    Ok(())
}
