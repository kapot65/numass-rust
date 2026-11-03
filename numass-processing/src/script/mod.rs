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
#[cfg(test)]
mod tests;
mod trace;

pub type ScriptError = ulua::Error;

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
