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
//! прелюдии (`PRELUDE`): `snap` перед вызовом скрипта, `commit` после.
//! Тяжёлая математика хоста ([`ScriptHost`]) работает с буфером напрямую,
//! без обхода таблиц, и сама обновляет снимок.
//!
//! [`StaticPointParams`](crate::preprocess::StaticPointParams) передаётся глобалом
//! `static_params` (зеркало имени типа): таблица собирается один раз на прогон
//! точки.
//!
//! VM создаётся для каждого вызова шага в потоке, выполнившем этот вызов.

mod buffer;
#[cfg(any(feature = "egui", test))]
mod defs;
mod fields;
mod host;
mod runtime;
#[cfg(any())] // Порт тестов на `f16`-буфер отложен: см. PR ветки hard-optimization.
mod tests;
mod trace;

pub type ScriptError = ulua::Error;

/// Текст ошибки из panic-payload `lua_exception` — судя по тому, что VM
/// положил на свой стек к моменту throw (обычно `"chunk:line: message"`).
///
/// Используется только на wasm (`panic = abort`): `catch_unwind` в ulua-vm
/// там не срабатывает, и `error()` в скрипте доходит до trap'а. Panic hook
/// при этом вызывается — эта функция позволяет ему вывести осмысленное
/// сообщение в консоль до смерти модуля. Для любых других payload
/// возвращает `None`.
#[cfg(target_arch = "wasm32")]
pub fn lua_exception_message(payload: &(dyn std::any::Any + Send)) -> Option<String> {
    let exc = payload.downcast_ref::<ulua::vm::records::lua_exception::lua_exception>()?;
    // SAFETY: как в `lua_exception::what` — для ErrRun ошибка лежит на стеке
    // того же состояния, из которого брошен payload (один поток).
    let ptr = exc.what();
    if ptr.is_null() {
        return None;
    }
    // SAFETY: what() возвращает NUL-terminated C-строку.
    let bytes = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_bytes();
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// Насыщает `Once` silencing-хука ulua-vm **до** установки собственного
/// panic hook.
///
/// Иначе при первом pcall VM сделает `take_hook()`, заберёт наш hook как
/// `previous`, а для `lua_exception` payload вернётся раньше делегирования —
/// наш hook никогда не увидит lua-throw. После priming хук ulua не
/// переустановится, и наш hook останется активным.
#[cfg(target_arch = "wasm32")]
pub fn prime_lua_exception_silencer() {
    ulua::vm::functions::install_lua_exception_panic_hook::install_lua_exception_panic_hook();
}

#[cfg(any(feature = "egui", test))]
pub(crate) use defs::check_script;
#[cfg(feature = "egui")]
pub(crate) use defs::completion_words;
#[cfg(any(feature = "egui", test))]
pub use defs::typecheck_script;
#[cfg(any(feature = "egui", test))]
pub(crate) use host::host_hover_lines;
pub use host::{PreprocessHost, ScriptHost};
pub use runtime::ScriptRuntime;
