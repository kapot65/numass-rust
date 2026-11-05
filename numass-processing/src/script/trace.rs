//! Писатели следа: регистрация `host.curve`/`hline`/`vline`/`markers`/`log`.

use ulua::{Function, Lua, Table, Value};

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
    // message — значение любого типа: writer отрендерит его в строку
    // (см. [`Renderer`]), так же как это делает интерполяция строк Luau.
    if spec.raw_get::<Value>("message")?.is_nil() {
        return Err(ScriptError::RuntimeError(format!(
            "{name}: missing field `message`"
        )));
    }
    field_string(spec, "timestamp")?;
    Ok(())
}

/// Предел вложенности при рендере таблицы в `message`: дальше — `{...}`.
/// Обрезает и зацикленные таблицы, которые иначе растут вечно.
const RENDER_MAX_DEPTH: usize = 6;

/// Глобальный бюджет узлов (значений) на один рендер `message`. Не даёт
/// широкой таблице разуть строку до мегабайтов: после исчерпания значения
/// рендерятся как `...`.
const RENDER_BUDGET: usize = 512;

/// Рендер Lua-значения в читаемую строку. Чистый Rust без вызова Lua:
/// колбэк `host.*` уже исполняется внутри VM, повторный вход на wasm
/// зависает (см. [`append`]), поэтому недоступны и `tostring`, и serde.
/// Таблицы обходятся сырым итератором `pairs` (`lua_next`, он тоже не зовёт
/// пользовательский код) и печатаются как конструктор: `{1, "two",
/// {a = 1}}`, а не `table: 0x…`. Ключи строк сортируются: порядок обхода
/// от хеша и меняется от запуска к запуску.
struct Renderer {
    budget: usize,
}

impl Renderer {
    fn value(&mut self, value: &Value, depth: usize, nested: bool) -> Result<String, ScriptError> {
        if self.budget == 0 {
            return Ok("...".to_owned());
        }
        self.budget -= 1;
        Ok(match value {
            Value::Nil => "nil".to_owned(),
            Value::Boolean(v) => v.to_string(),
            // ulua сворачивает целые Lua-числа в Integer при чтении слота,
            // поэтому `{1, 2, 3}` печатается без дробных хвостов.
            Value::Integer(v) => v.to_string(),
            Value::Number(v) => format!("{v:?}"),
            Value::String(v) => {
                let text = v.to_string_lossy();
                if nested { quote_string(&text) } else { text }
            }
            Value::Table(table) => return self.table(table, depth),
            Value::Vector(v) => format!("vector3({:?}, {:?}, {:?})", v.x(), v.y(), v.z()),
            Value::Buffer(buffer) => format!("<buffer: {} bytes>", buffer.len()),
            Value::Function(_) => "<function>".to_owned(),
            Value::Thread(_) => "<thread>".to_owned(),
            Value::LightUserData(_) => "<lightuserdata>".to_owned(),
            Value::UserData(_) => "<userdata>".to_owned(),
            Value::Error(error) => format!("<error: {error}>"),
        })
    }

    /// `{a = 1, b = {2, 3}}`: последовательная часть `1..=n` без ключей;
    /// дыры и прочие ключи — `[key] = value`, идентификаторы — `key = value`.
    /// Строки внутри таблиц — в кавычках: `{a = "b"}` и `{ab}` должны
    /// различаться при чтении лога.
    fn table(&mut self, table: &Table, depth: usize) -> Result<String, ScriptError> {
        if depth >= RENDER_MAX_DEPTH {
            return Ok("{...}".to_owned());
        }
        let mut indexed = Vec::new();
        let mut named = Vec::new();
        for pair in table.pairs::<Value, Value>() {
            let (key, value) = pair?;
            match key {
                Value::Integer(index) => indexed.push((index, value)),
                key => named.push((key, value)),
            }
        }
        indexed.sort_unstable_by_key(|(index, _)| *index);

        // Последовательная часть кончается на первой дырке; хвост — ключи [k].
        let mut len = 0;
        while len < indexed.len() && indexed[len].0 == len as i64 + 1 {
            len += 1;
        }
        named.extend(
            indexed[len..]
                .iter()
                .map(|(index, value)| (Value::Integer(*index), value.clone())),
        );
        sort_named(&mut named);

        let mut out = String::from("{");
        let mut first = true;
        for (_, value) in &indexed[..len] {
            if !first {
                out.push_str(", ");
            }
            first = false;
            out.push_str(&self.value(value, depth + 1, true)?);
        }
        for (key, value) in &named {
            if !first {
                out.push_str(", ");
            }
            first = false;
            out.push_str(&key_text(key)?);
            out.push_str(" = ");
            out.push_str(&self.value(value, depth + 1, true)?);
        }
        out.push('}');
        Ok(out)
    }
}

/// `message` скрипта — строка в следе. Верхний уровень без кавычек:
/// `{ message = "kept" }` печатается как `kept`, как раньше.
fn render_message(value: &Value) -> Result<String, ScriptError> {
    Renderer {
        budget: RENDER_BUDGET,
    }
    .value(value, 0, false)
}

/// Ключ записи: идентификатор — как в конструкторе `{key = 1}`, прочее —
/// через скобки `[1]` / `["a b"]`.
fn key_text(key: &Value) -> Result<String, ScriptError> {
    match key {
        Value::String(text) => {
            let text = text.to_string_lossy();
            if is_identifier(&text) {
                Ok(text)
            } else {
                Ok(format!("[{}]", quote_string(&text)))
            }
        }
        _ => Ok(format!(
            "[{}]",
            Renderer { budget: usize::MAX }.value(key, 0, true)?
        )),
    }
}

/// Порядок именованных записей: числа по возрастанию, строки
/// лексикографически, прочие виды ключей последними (в порядке обхода).
fn sort_named(entries: &mut [(Value, Value)]) {
    entries.sort_by(|(a, _), (b, _)| {
        key_rank(a).cmp(&key_rank(b)).then_with(|| match (a, b) {
            (Value::Integer(x), Value::Integer(y)) => x.cmp(y),
            (Value::Number(x), Value::Number(y)) => x.total_cmp(y),
            (Value::String(x), Value::String(y)) => x.to_string_lossy().cmp(&y.to_string_lossy()),
            _ => std::cmp::Ordering::Equal,
        })
    });
}

/// Ранг вида ключа: числа, строки, прочее.
fn key_rank(key: &Value) -> u8 {
    match key {
        Value::Integer(_) | Value::Number(_) => 0,
        Value::String(_) => 1,
        _ => 2,
    }
}

fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn quote_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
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

/// Писатель `host.log`: в след кладётся новая запись, где `message` — уже
/// готовая строка. След сериализуется через serde вне колбэка, а там
/// `TraceLog.message` — `String`. Новая таблица вместо мутирования
/// присланной: скрипт волен переиспользовать свою спецификацию на кадр.
fn log_writer(lua: &Lua) -> Result<Function, ScriptError> {
    lua.create_function(move |lua, (trace, spec): (Option<Table>, Table)| {
        check_log_spec(&spec, "host.log")?;
        let Some(trace) = trace else {
            return Ok(());
        };
        let message = spec.raw_get::<Value>("message")?;
        let message = render_message(&message)?;
        let entry = lua.create_table();
        entry.raw_set("message", message)?;
        if let Some(timestamp) = field_string(&spec, "timestamp")? {
            entry.raw_set("timestamp", timestamp)?;
        }
        append(lua, Some(&trace), "stdout", entry)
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
    host.set("log", log_writer(lua)?)?;
    Ok(())
}
