//! Разбор полей Luau-таблиц — спецификаций следа (`host.curve`/`hline`/
//! `vline`/`markers`/`log`).

use ulua::Table;

use super::ScriptError;
use crate::debug_trace::{TraceColor, TraceMarker, TraceStyle};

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

pub(super) fn require_number(table: &Table, name: &str, key: &str) -> Result<f64, ScriptError> {
    field_number(table, key)?
        .ok_or_else(|| ScriptError::RuntimeError(format!("{name}: missing field `{key}`")))
}

pub(super) fn field_string(table: &Table, key: &str) -> Result<Option<String>, ScriptError> {
    match table.raw_get::<ulua::Value>(key)? {
        ulua::Value::Nil => Ok(None),
        ulua::Value::String(value) => Ok(Some(value.to_string_lossy())),
        _ => Err(ScriptError::RuntimeError(format!(
            "{key}: expected a string"
        ))),
    }
}

pub(super) fn field_bool(table: &Table, key: &str) -> Result<Option<bool>, ScriptError> {
    match table.raw_get::<ulua::Value>(key)? {
        ulua::Value::Nil => Ok(None),
        ulua::Value::Boolean(value) => Ok(Some(value)),
        _ => Err(ScriptError::RuntimeError(format!(
            "{key}: expected a boolean"
        ))),
    }
}

/// Канал `0..=255` или отсутствие поля. Дробное и слишком большое — ошибка.
pub(super) fn field_channel(table: &Table, name: &str) -> Result<Option<u8>, ScriptError> {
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

pub(super) fn field_style(table: &Table, name: &str) -> Result<Option<TraceStyle>, ScriptError> {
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

pub(super) fn field_marker(table: &Table, name: &str) -> Result<Option<TraceMarker>, ScriptError> {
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

pub(super) fn field_color(table: &Table, name: &str) -> Result<Option<TraceColor>, ScriptError> {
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
pub(super) fn field_points(table: &Table, name: &str) -> Result<Vec<[f64; 2]>, ScriptError> {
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
