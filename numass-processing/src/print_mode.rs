//! Print mode нативных вьюверов (`--printmode`): светлая тема, жирный
//! текст и более жирные кривые на всех графиках.
//!
//! Цвета графиков, видимые на светлом фоне, берутся из словаря
//! [`crate::palette::PRINT`] (см. [`crate::palette`]).
//!
//! Флаг глобальный: вьювер включает его один раз на старте
//! ([`set`]), а рисующие хелперы читают его в каждом вызове
//! ([`enabled`], [`width`], [`thickness`]).

use std::sync::atomic::{AtomicBool, Ordering};

static PRINT_MODE: AtomicBool = AtomicBool::new(false);

/// Во сколько раз увеличивается толщина линий в print mode.
pub const LINE_WIDTH_FACTOR: f32 = 3.0;

/// Во сколько раз увеличивается радиус точек-маркеров в print mode.
pub const MARKER_RADIUS_FACTOR: f32 = 2.0;

/// Включает/выключает print mode (вызывается при старте вьювера).
pub fn set(enabled: bool) {
    PRINT_MODE.store(enabled, Ordering::Relaxed);
}

/// Активен ли print mode.
pub fn enabled() -> bool {
    PRINT_MODE.load(Ordering::Relaxed)
}

/// Толщина линии с базой `base`: в print mode все кривые жирнее.
pub fn width(base: f32) -> f32 {
    if enabled() {
        base * LINE_WIDTH_FACTOR
    } else {
        base
    }
}

/// То же для необязательной толщины у хелперов рисования: `None`
/// означает толщину egui_plot по умолчанию (1.0).
pub fn thickness(base: Option<f32>) -> Option<f32> {
    if enabled() {
        Some(base.unwrap_or(1.0) * LINE_WIDTH_FACTOR)
    } else {
        base
    }
}

/// Радиус точки-маркера с базой `base`: в print mode точки крупнее.
/// `1.0` — радиус `Points` в egui_plot по умолчанию.
pub fn radius(base: f32) -> f32 {
    if enabled() {
        base * MARKER_RADIUS_FACTOR
    } else {
        base
    }
}
