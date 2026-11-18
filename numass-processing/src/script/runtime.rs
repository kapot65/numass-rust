//! VM скриптового шага: `snap` → вызов скрипта → `commit`, переиспользование
//! таблиц и скрытых буферов между кадрами.

use std::cell::RefCell;

use ulua::rt::LuaSerdeExt;
use ulua::{Buffer, Compiler, Function, IntoLua, Lua, Table};

use super::ScriptError;
use super::buffer::{BUFFER_KEY, f32_from_bytes, write_buffer};
use super::host::ScriptHost;
use crate::debug_trace::DebugTrace;
use crate::preprocess::{ProcessedFrame, ProcessedPoint, Samples, StaticPointParams};

/// Прелюдия: синхронизация таблицы-снимка и скрытого буфера канала.
///
/// Обоснование Luau-стороны (JIT циклов `buffer.*`) — в шапке файла.
const PRELUDE: &str = include_str!("luau/prelude.luau");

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
        // debug_level 1 (lineinfo) — номер строки в runtime-ошибках скрипта
        // (`preprocess:5: ...`). Нужен только на wasm: там lua-throw доходит до
        // trap'а, и текст ошибки виден лишь через panic hook в консоли браузера
        // (номер строки там критичен). На native ошибка приходит как `Err`,
        // а lineinfo лишь раздувает байткод.
        let compiler = Compiler::new()
            .set_optimization_level(2)
            .set_coverage_level(0)
            .set_type_info_level(0);
        #[cfg(target_arch = "wasm32")]
        let compiler = compiler.set_debug_level(1);
        #[cfg(not(target_arch = "wasm32"))]
        let compiler = compiler.set_debug_level(0);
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
            for (id, channel) in frame.iter() {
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

        for (slot, (_, channel)) in channels.iter_mut().zip(frame.iter()) {
            // Предыдущий кадр мог убрать ключ. Слот тот же, ключ возвращается.
            table.raw_set(i64::from(slot.id), slot.body.clone())?;
            slot.body.raw_set("delay", channel.delay)?;
            // Буфер живёт в теле канала: host-функции могут заменить его
            // (например, `host.fir` укорачивает сигнал).
            let widened = channel.samples.to_f32();
            write_buffer(&self.lua, &slot.body, &widened)?;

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
            let widened = f32_from_bytes(&buffer.to_vec())
                .into_iter()
                .take(len)
                .collect::<Vec<f32>>();
            channel.samples = Samples::from_f32_slice(&widened);
        }
        for id in removed {
            frame.remove(&id);
        }
        Ok(())
    }
}
