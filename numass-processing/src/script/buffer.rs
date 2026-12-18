//! Скрытый Luau `buffer` канала: копирование отсчётов между таблицей и байтовым
//! буфером, сдвиг `delay`.

use ulua::{Buffer, Function, Lua, Table};

use super::ScriptError;

/// Ключ, под которым канал-таблица хранит скрытый буфер.
///
/// Итерация `for _, channel in frame` проходит по кадру, а не по телу канала,
/// поэтому ключ не виден обычным скриптам.
pub(super) const BUFFER_KEY: &str = "__buffer";

/// Копирует скрытый буфер канала в `Vec<f32>`.
///
/// Для host-функций, которым нужны отсчёты целиком: чтение через `to_vec`
/// стоит ~0.4 нс/отсчёт, в отличие от обхода таблицы (~23 нс/отсчёт).
pub(super) fn channel_samples(body: &Table) -> Result<Vec<f32>, ScriptError> {
    let buffer: Buffer = body.raw_get(BUFFER_KEY)?;
    Ok(f32_from_bytes(&buffer.to_vec()))
}

/// Записывает `samples` в скрытый буфер канала. Буфер пересоздаётся, если
/// длина изменилась.
pub(super) fn write_buffer(lua: &Lua, body: &Table, samples: &[f32]) -> Result<(), ScriptError> {
    let bytes = f32_to_bytes(samples);
    let mut buffer: Buffer = body.raw_get(BUFFER_KEY)?;
    if buffer.len() != bytes.len() {
        buffer = lua.create_buffer_with_capacity(bytes.len())?;
        body.raw_set(BUFFER_KEY, buffer.clone())?;
    }
    buffer.write_bytes(0, &bytes);
    Ok(())
}

/// Записывает `samples` в скрытый буфер канала и обновляет таблицу-снимок:
/// скрипт сразу читает новые значения обычным синтаксисом.
pub(super) fn set_channel_samples(
    lua: &Lua,
    body: &Table,
    samples: &[f32],
) -> Result<(), ScriptError> {
    write_buffer(lua, body, samples)?;

    let snap: Function = lua.globals().raw_get("__snap_channel")?;
    snap.call::<()>(body.clone())
}

/// Прибавляет `shift` к полю `delay` тела канала.
///
/// Компенсация шагов, укорачивающих сигнал или сдвигающих события
/// (окно FIR); `read_back` вернёт `delay` в кадр.
pub(super) fn add_delay(body: &Table, shift: i64) -> Result<(), ScriptError> {
    let delay: i64 = body.raw_get("delay")?;
    let delay = delay
        .checked_add(shift)
        .ok_or_else(|| ScriptError::RuntimeError("channel delay overflow".into()))?;
    body.raw_set("delay", delay)
}

/// Распаковывает f32 LE из байтов буфера.
pub(super) fn f32_from_bytes(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect()
}

/// Упаковывает отсчёты в f32 LE для буфера.
pub(super) fn f32_to_bytes(samples: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}
