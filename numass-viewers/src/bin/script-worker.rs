#![cfg_attr(not(target_arch = "wasm32"), allow(unused))]
//! Отдельный wasm-воркер для исполнения preprocess-скриптов.
//!
//! Lua-throw в ulua — паника, а на wasm32-unknown-unknown (panic=abort)
//! паники не перехватываются: в главном модуле любой `error()` в скрипте
//! уронил бы всего интерфейса. Здесь воркер расходуем: trap убивает лишь
//! этот wasm-экземпляр, а главный модуль принимает это как `Err` (onerror)
//! и показывает ошибку, продолжая работать.

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    panic!("this binary is not meant to be run on desktop")
}

#[cfg(target_arch = "wasm32")]
fn main() {
    // Сначала насыщаем silencing-хук ulua-vm: при первом pcall он делает
    // take_hook() и для lua_exception не делегирует previous-хуку, поэтому
    // наш hook, установленный раньше, никогда бы не увидел lua-throw.
    numass_processing::script::prime_lua_exception_silencer();
    // Свой hook поверх console_error_panic_hook: на wasm собираем
    // panic=abort (ADR-0005), поэтому lua-throw (panic_any(lua_exception))
    // не ловится catch_unwind и доходит до trap'а — hook вызывается перед
    // abort, и мы успеваем вывести текст ошибки скрипта в консоль.
    std::panic::set_hook(Box::new(|info| {
        if let Some(message) = numass_processing::script::lua_exception_message(info.payload()) {
            web_sys::console::error_1(&wasm_bindgen::JsValue::from_str(&format!(
                "preprocess script runtime error: {message}"
            )));
        }
        console_error_panic_hook::hook(info);
    }));
    numass_viewers::script_worker::run_script_worker();
}
