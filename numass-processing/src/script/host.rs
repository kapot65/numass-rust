//! Хост-функции скриптов: канальные операции `host.fir`/`host.lpf`/
//! `host.hpf`, `host.remove` и подключение писателей следа.

use ulua::{FromLuaMulti, Lua, Table};

use super::ScriptError;
use super::buffer::{add_delay, channel_samples, set_channel_samples};
use super::trace::register_trace;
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
/// станет runtime-ошибкой Luau. Hover-подсказка — `HOVER` рядом с операцией.
trait ChannelOp {
    /// Имя в таблице `host`.
    const NAME: &'static str;
    /// Hover-подсказка редактора: сигнатура и назначение.
    const HOVER: &'static str;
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
    const NAME: &'static str = "fir";
    const HOVER: &'static str =
        "host.fir(channel, left, center, right) — FIR, аналог PreprocessStep::Fir";
    type Args = (u16, u16, u16);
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
    const NAME: &'static str = "lpf";
    const HOVER: &'static str = "host.lpf(channel, width) — скользящее среднее (низкие частоты)";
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
    const HOVER: &'static str =
        "host.hpf(channel, width) — вычитает локальное среднее (высокие частоты, width >= 3)";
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

/// Реестр [`PreprocessHost`]: единственный список операций — из него
/// генерируются `install` и hover-подсказки редактора, рассинхрон
/// невозможен. Операция вне схемы «канал → канал» (например, FFT со
/// спектром на выходе) регистрируется в `install` вручную через `host.set`.
macro_rules! preprocess_host_ops {
    ($($op:ident),* $(,)?) => {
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
        pub fn host_hover_lines() -> &'static [&'static str] {
            &[
                $($op::HOVER,)*
                "host.remove(frame, id) — убрать канал из кадра (то же, что frame[id] = nil)",
                "host.curve(trace, curve) — кривая в отладочный след; nil ничего не пишет",
                "host.hline(trace, line) — горизонталь в след",
                "host.vline(trace, line) — вертикаль в след",
                "host.markers(trace, markers) — маркеры в след",
                "host.log(trace, entry) — запись stdout следа; entry.message любого типа",
            ]
        }
    };
}
preprocess_host_ops!(FirOp, LpfOp, HpfOp);
