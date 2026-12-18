//! Хост-функции скриптов: канальные операции `host.fir`/`host.lpf`/
//! `host.hpf`, `host.remove` и подключение писателей следа.

use ulua::{FromLuaMulti, Lua, Table};

use super::ScriptError;
use super::buffer::{add_delay, channel_samples, set_channel_samples};
use super::defs::{self, HostBinding};
use super::trace;
use crate::preprocess::{emulate_fir, high_pass, moving_average};

/// Набор функций, доступных скрипту через глобал `host`.
///
/// [`install`](ScriptHost::install) вызывается один раз при сборке VM.
/// Реализация регистрирует тяжёлую математику, свёртки, отрисовку графиков
/// и прочие операции, которые не выражаются циклом Luau. Сам шаг про имена
/// этих функций ничего не знает. Как добавить функцию —
/// [ADR 0005](../../../docs/adr/0005-embedded-scripting.md) (рецепт, контракт, грабли).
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
/// станет runtime-ошибкой Luau.
trait ChannelOp: ChannelBinding {
    fn run(samples: &[f32], args: &Self::Args) -> Result<Vec<f32>, String>;
    /// Сдвиг `delay` канала после операции; 0 — не менять.
    fn delay_shift(args: &Self::Args) -> i64;
}

trait ChannelBinding {
    const NAME: &'static str;
    type Args: FromLuaMulti;
}

/// Скелетон регистрации: буфер → математика → буфер + снимок → `delay`.
fn register_channel_op<Op: ChannelOp + 'static>(
    lua: &Lua,
    host: &Table,
) -> Result<(), ScriptError> {
    host.set(
        Op::NAME,
        lua.create_function(|lua, (body, args): (Table, Op::Args)| {
            let buffers: Table = lua.named_registry_value(super::buffer::BUFFERS)?;
            let samples = channel_samples(&buffers, &body)?;
            let filtered = Op::run(&samples, &args).map_err(ScriptError::RuntimeError)?;
            set_channel_samples(lua, &buffers, &body, &filtered)?;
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
    fn run(samples: &[f32], &(left, center, right): &Self::Args) -> Result<Vec<f32>, String> {
        if left == 0 && right == 0 {
            return Err("host.fir: at least one wing must be nonzero".into());
        }
        Ok(emulate_fir(
            samples,
            usize::from(right),
            usize::from(center),
            usize::from(left),
        ))
    }
    fn delay_shift(&(left, center, right): &Self::Args) -> i64 {
        i64::from(left) + i64::from(center) + i64::from(right)
    }
}

/// Скользящее среднее ширины `width` — фильтр низких частот: то же окно,
/// что у `PreprocessStep::Fir` только справа (`right = width`), поэтому
/// длина и `delay` меняются так же.
struct LpfOp;
impl ChannelOp for LpfOp {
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
        REMOVE_NAME,
        lua.create_function(|_, (frame, id): RemoveArgs| {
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

// No catch-all: a new Rust argument type requires an explicit Luau mapping.
macro_rules! luau_type {
    (u16) => {
        "number"
    };
    (u8) => {
        "number"
    };
}

macro_rules! binding {
    (@entry $name:ident, $signature:expr) => {
        (stringify!($name), $signature, concat!(stringify!($name), ": ", $signature, ","))
    };
    ($name:ident($first:ident: $ty:expr $(, $arg:ident: $other:expr)*)) => {
        binding!(@entry $name, concat!("(", stringify!($first), ": ", $ty, $(", ", stringify!($arg), ": ", $other,)* ") -> ()"))
    };
}

macro_rules! hover {
    ($name:ident($first:ident $(, $arg:ident)*), $summary:literal) => {
        concat!("host.", stringify!($name), "(", stringify!($first), $(", ", stringify!($arg),)* ") — ", $summary)
    };
}

// Channel operations and remove share their actual decoder types with the
// declarations. Each trace writer must have a matching function in trace.rs.
macro_rules! preprocess_host_ops {
    (
        channels { $($op:ident => $name:ident($($arg:ident: $ty:ident),*) $summary:literal;)* }
        $remove:ident($id:ident: $id_ty:ident) $remove_doc:literal;
        trace { $($writer:ident($spec:ident: $kind:ident) $doc:literal;)* }
    ) => {
        $(impl ChannelBinding for $op {
            const NAME: &'static str = stringify!($name);
            type Args = ($($ty,)*);
        })*
        const REMOVE_NAME: &str = stringify!($remove);
        type RemoveArgs = (Table, $id_ty);

        impl ScriptHost for PreprocessHost {
            fn install(&self, lua: &Lua, host: &Table) -> Result<(), ScriptError> {
                $(register_channel_op::<$op>(lua, host)?;)*
                register_remove(lua, host)?;
                $(host.set(stringify!($writer), trace::$writer(lua)?)?;)*
                Ok(())
            }
        }

        const BINDINGS: &[HostBinding] = &defs::checked_bindings(defs::host_block(), [
            $(binding!($name(channel: "Channel" $(, $arg: luau_type!($ty))*)),)*
            binding!(refresh(channel: "Channel")),
            binding!($remove(frame: "Frame", $id: luau_type!($id_ty))),
            $(binding!($writer(trace: "DebugTrace?", $spec: stringify!($kind))),)*
        ]);

        /// Compact compatibility view for the egui editor.
        pub fn host_hover_lines() -> &'static [&'static str] {
            &[
                $(hover!($name(channel $(, $arg)*), $summary),)*
                hover!(refresh(channel), "обновить снимок отсчётов канала из буфера"),
                hover!($remove(frame, $id), $remove_doc),
                $(hover!($writer(trace, $spec), $doc),)*
            ]
        }
    };
}

preprocess_host_ops! {
    channels {
        FirOp => fir(left: u16, center: u16, right: u16) "FIR, аналог PreprocessStep::Fir";
        LpfOp => lpf(width: u16) "скользящее среднее (низкие частоты)";
        HpfOp => hpf(width: u16) "вычитает локальное среднее (высокие частоты, width >= 3)";
    }
    remove(id: u8) "убрать канал из кадра (то же, что frame[id] = nil)";
    trace {
        curve(curve: TraceCurve) "кривая в отладочный след; nil ничего не пишет";
        hline(line: TraceHLine) "горизонталь в след";
        vline(line: TraceVLine) "вертикаль в след";
        markers(markers: TraceMarkers) "маркеры в след";
        log(entry: TraceLog) "запись stdout следа; entry.message любого типа";
    }
}

impl PreprocessHost {
    /// Definitions shared by the type checker and external language servers.
    pub const DEFS: &'static str = defs::SCRIPT_DEFS;

    pub fn binding(name: &str) -> Option<&'static HostBinding> {
        BINDINGS.iter().find(|binding| binding.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "stale host declaration")]
    fn rejects_same_name_with_wrong_argument_type() {
        defs::checked_bindings(
            "--- Filter\nlpf: (channel: Channel, width: string) -> (),\n}",
            [binding!(lpf(channel: "Channel", width: luau_type!(u16)))],
        );
    }

    #[test]
    #[should_panic(expected = "unexpected host declaration")]
    fn rejects_unregistered_declaration() {
        defs::checked_bindings("--- Extra\nextra: () -> (),\n}", []);
    }

    #[test]
    fn metadata_covers_every_declared_host_member() {
        for name in defs::parse_defs(PreprocessHost::DEFS).members_of("host") {
            let binding = PreprocessHost::binding(&name).unwrap();
            assert!(!binding.documentation().is_empty(), "{name}");
            assert!(!binding.documentation().contains("--- "), "{name}");
            assert!(PreprocessHost::DEFS.contains(&format!("{name}: {},", binding.signature)));
        }
        assert!(PreprocessHost::binding("unknown").is_none());
    }
}
