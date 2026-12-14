//! Палитра графиков вьюверов: два константных словаря цветов — обычный
//! режим (тёмная тема) и print mode (светлая тема, печать на белой бумаге).
//!
//! Модуль сам не зависит от egui: цвета геометрии следа — [`TraceColor`] в
//! линейном RGB, их пишет `numass_processing`, а перевод в `Color32` делает
//! адаптер ([`TraceColor::to_color32`], фича `egui`). Генеративные цвета
//! каналов задаются параметрами HSV, поэтому один канал получает один и тот
//! же цвет в egui и в plotly.

use crate::debug_trace::TraceColor;
use crate::print_mode;

/// Параметры генеративных цветов каналов: HSV, компоненты в `0..=1`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelColors {
    pub saturation: f32,
    pub value: f32,
}

impl ChannelColors {
    /// Цвет канала `idx`. Hue растёт по золотому сечению: соседние каналы
    /// максимально далеки по цветовому кругу.
    pub fn color(self, idx: usize) -> TraceColor {
        let golden_ratio = (5.0_f32.sqrt() - 1.0) / 2.0;
        let [r, g, b] = rgb_from_hsv((idx as f32 * golden_ratio, self.saturation, self.value));
        TraceColor::new(r, g, b)
    }
}

/// Цвета одного режима.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Горизонталь порога триггера (`TRIGGER` в следе).
    pub trigger: TraceColor,
    /// Границы reset-интервала (`RESET` в следе).
    pub reset: TraceColor,
    /// Границы плохого блока на плотности триггеров.
    pub bad_block: TraceColor,
    /// Отметка выделенной точки (selection в data-viewer).
    pub selection: TraceColor,
    /// Генеративные цвета каналов.
    pub channels: ChannelColors,
}

/// Обычный режим: тёмная тема, светлые акценты.
pub const DARK: Palette = Palette {
    trigger: TraceColor::WHITE,
    reset: TraceColor::WHITE,
    bad_block: TraceColor::WHITE,
    selection: TraceColor::WHITE,
    channels: ChannelColors {
        saturation: 0.85,
        value: 0.5,
    },
};

/// Print mode: светлая тема. Белое на белом не видно, поэтому акценты
/// чёрные, а каналы насыщеннее и темнее — так они контрастнее на бумаге.
pub const PRINT: Palette = Palette {
    trigger: TraceColor::BLACK,
    reset: TraceColor::BLACK,
    bad_block: TraceColor::BLACK,
    selection: TraceColor::BLACK,
    channels: ChannelColors {
        saturation: 1.0,
        value: 0.45,
    },
};

/// Словарь цветов текущего режима (флаг [`print_mode::enabled`]).
pub fn palette() -> &'static Palette {
    if print_mode::enabled() { &PRINT } else { &DARK }
}

/// Линейный RGB из HSV. Копия `ecolor::rgb_from_hsv`: hue заворачивается, s и
/// промежуточные компоненты — как у `Color32::from(Hsva)`.
fn rgb_from_hsv((h, s, v): (f32, f32, f32)) -> [f32; 3] {
    let h = (h.fract() + 1.0).fract();
    let s = s.clamp(0.0, 1.0);
    let f = h * 6.0 - (h * 6.0).floor();
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    match (h * 6.0).floor() as i32 % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        5 => [v, p, q],
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// На светлом фоне print mode белые акценты не видны: там они чёрные.
    #[test]
    fn print_mode_uses_dark_accents() {
        assert_eq!(DARK.trigger, TraceColor::WHITE);
        assert_eq!(PRINT.trigger, TraceColor::BLACK);
        assert_eq!(DARK.reset, TraceColor::WHITE);
        assert_eq!(PRINT.reset, TraceColor::BLACK);
        assert_eq!(PRINT.bad_block, TraceColor::BLACK);
        assert_eq!(PRINT.selection, TraceColor::BLACK);
    }

    /// Генеративные цвета print mode темнее и насыщеннее: сумма компонент
    /// (яркость) у того же канала меньше, а цвета каналов по-прежнему
    /// различаются и лежат в допустимом диапазоне.
    #[test]
    fn print_mode_channels_are_darker_and_distinct() {
        for idx in 0..7 {
            let dark = DARK.channels.color(idx);
            let print = PRINT.channels.color(idx);
            let sum = |color: TraceColor| color.r + color.g + color.b;
            assert!(sum(print) < sum(dark), "channel {idx} is not darker");
            for component in [print.r, print.g, print.b] {
                assert!((0.0..=1.0).contains(&component));
            }
        }
        assert_ne!(PRINT.channels.color(0), PRINT.channels.color(1));
    }
}
