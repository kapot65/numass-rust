//! Скрытые в легенде записи, переживающие смену кадра.
//!
//! `egui_plot` помнит скрытость только тех записей, которые есть в текущем
//! кадре: легенда собирает набор из отрисованных чекбоксов, и память плота
//! заменяется им целиком. Канал, которого нет в новом кадре, выпадает из
//! памяти и появляется снова видимым. Здесь скрытость хранится по id записи
//! (`Id::new(имя)` — так `egui_plot` строит id элемента и группирует легенду
//! по имени) и переносится на кадры, где записи нет.

use std::collections::{BTreeMap, HashSet};

use egui::Id;
use egui_plot::{Legend, PlotMemory};

/// Постоянный id плота по его имени.
///
/// `Plot::new(name)` сам строит id через `ui.make_persistent_id` — он зависит
/// от места в UI, а после отрисовки память плота (скрытость легенды) нужно
/// прочитать по тому же id.
pub fn plot_id(name: &str) -> Id {
    Id::new(name)
}

/// One label per channel drawn in this frame, shared with legend sync.
#[derive(Default)]
pub(crate) struct ChannelLabels(BTreeMap<u8, String>);

impl ChannelLabels {
    pub(crate) fn label(&mut self, channel: u8) -> &str {
        self.0
            .entry(channel)
            .or_insert_with(|| format!("ch #{}", usize::from(channel) + 1))
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.0.values().map(String::as_str)
    }
}

/// Скрытые записи легенды одного плота.
#[derive(Clone, Default)]
pub struct LegendHidden {
    hidden: HashSet<Id>,
}

impl LegendHidden {
    /// Скрыть записи по имени (например, сырые кривые каналов по умолчанию).
    pub fn hide(&mut self, names: impl IntoIterator<Item = impl Into<String>>) {
        self.hidden.extend(names.into_iter().map(|name| {
            let name: String = name.into();
            Id::new(name)
        }));
    }

    /// Легенда плота с сохранённой скрытостью.
    pub fn legend(&self) -> Legend {
        Legend::default().hidden_items(self.hidden.iter().copied())
    }

    /// Забрать состояние легенды после отрисовки плота.
    ///
    /// `present` — имена записей текущего кадра. Для них авторитетно то, что
    /// вернул плот (там клики пользователя); скрытость записей, которых в
    /// кадре нет, сохраняется до их возвращения.
    pub fn update<'a>(
        &mut self,
        ctx: &egui::Context,
        plot_id: Id,
        present: impl IntoIterator<Item = &'a str>,
    ) {
        let present = present.into_iter().map(Id::new).collect();
        let memory_hidden = PlotMemory::load(ctx, plot_id)
            .map(|memory| memory.hidden_items)
            .unwrap_or_default();
        self.sync(present, memory_hidden);
    }

    fn sync(&mut self, present: HashSet<Id>, memory_hidden: impl IntoIterator<Item = Id>) {
        // Записи текущего кадра судит плот; записи прошлых кадров остаются.
        self.hidden.retain(|id| !present.contains(id));
        self.hidden.extend(memory_hidden);
    }

    #[cfg(test)]
    fn contains(&self, name: &str) -> bool {
        self.hidden.contains(&Id::new(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_labels_list_each_drawn_channel_once() {
        let mut labels = ChannelLabels::default();
        assert_eq!(labels.names().count(), 0);
        assert_eq!(labels.label(0), "ch #1");
        assert_eq!(labels.label(u8::MAX), "ch #256");
        assert_eq!(labels.label(0), "ch #1");
        assert_eq!(labels.names().collect::<Vec<_>>(), ["ch #1", "ch #256"]);
    }

    fn ids(names: &[&str]) -> HashSet<Id> {
        names.iter().map(|name| Id::new(*name)).collect()
    }

    /// Память плота читается по id из [`plot_id`], и скрытость из легенды
    /// в ней оказывается — на этом держится [`LegendHidden::update`].
    #[test]
    fn plot_memory_reports_hidden_legend_items() {
        use egui_plot::Line;

        let ctx = egui::Context::default();
        let id = plot_id("memory-test");
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            ..egui::RawInput::default()
        };

        let mut hidden = LegendHidden::default();
        hidden.hide(["b"]);
        let output = ctx.run_ui(input, |ui| {
            egui_plot::Plot::new("memory-test")
                .id(id)
                .legend(hidden.legend())
                .show(ui, |plot_ui| {
                    plot_ui.line(Line::new("a", vec![[0.0, 0.0], [1.0, 1.0]]));
                    plot_ui.line(Line::new("b", vec![[0.0, 1.0], [1.0, 0.0]]));
                });
        });
        output.drop_without_applying_deltas();

        let memory = PlotMemory::load(&ctx, id).expect("plot memory is stored under plot_id");
        assert!(memory.hidden_items.contains(&Id::new("b")));
        assert!(!memory.hidden_items.contains(&Id::new("a")));
    }

    /// Отрисовка одного кадра плота с заданными записями и обновление
    /// скрытости: так `update` работает в вьюверах.
    fn draw_frame(ctx: &egui::Context, legend: &mut LegendHidden, plot_id: Id, names: &[&str]) {
        use egui_plot::Line;

        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(400.0, 300.0),
            )),
            ..egui::RawInput::default()
        };
        let present = names.to_vec();
        let output = ctx.run_ui(input, |ui| {
            egui_plot::Plot::new("waveforms")
                .id(plot_id)
                .legend(legend.legend())
                .show(ui, |plot_ui| {
                    for name in &present {
                        plot_ui.line(Line::new(*name, vec![[0.0, 0.0], [1.0, 1.0]]));
                    }
                });
        });
        output.drop_without_applying_deltas();

        legend.update(ctx, plot_id, present.iter().copied());
    }

    /// Сквозной сценарий из жалобы: канал скрыли, в следующем кадре его нет —
    /// когда он вернётся, он должен быть скрыт.
    #[test]
    fn hidden_channel_stays_hidden_across_frames_without_it() {
        let ctx = egui::Context::default();
        let id = plot_id("waveforms");
        let mut legend = LegendHidden::default();
        legend.hide(["b"]);

        draw_frame(&ctx, &mut legend, id, &["a", "b"]);
        assert!(legend.contains("b"));

        // Кадр без канала b: память плота о нём забывает.
        draw_frame(&ctx, &mut legend, id, &["a"]);
        assert!(legend.contains("b"), "hidden state was lost");

        draw_frame(&ctx, &mut legend, id, &["a", "b"]);
        let memory = PlotMemory::load(&ctx, id).expect("plot memory is stored");
        assert!(memory.hidden_items.contains(&Id::new("b")));
    }

    /// Скрытый канал, пропавший из нового кадра, остаётся скрытым.
    #[test]
    fn hidden_channel_survives_frame_without_it() {
        let mut legend = LegendHidden::default();

        // Первый кадр: пользователь скрыл оба канала.
        legend.sync(ids(&["ch #1", "ch #2"]), ids(&["ch #1", "ch #2"]));
        assert!(legend.contains("ch #1") && legend.contains("ch #2"));

        // Новый кадр: канала 1 нет, и память плота о нём забыла.
        legend.sync(ids(&["ch #2"]), ids(&["ch #2"]));
        assert!(legend.contains("ch #1"), "hidden state was lost");
        assert!(legend.contains("ch #2"));
    }

    /// Канал, который пользователь снова показал, всплывает видимым и в
    /// кадрах, где он снова появится.
    #[test]
    fn unhidden_channel_is_forgotten() {
        let mut legend = LegendHidden::default();
        legend.sync(ids(&["ch #1"]), ids(&["ch #1"]));

        // В этом кадре запись показана: плота помнит её как видимую.
        legend.sync(ids(&["ch #1"]), ids(&[]));
        assert!(!legend.contains("ch #1"));

        // Кадр без канала 1: нечего переносить.
        legend.sync(ids(&["ch #2"]), ids(&["ch #2"]));
        assert!(!legend.contains("ch #1"));
    }

    /// Скрытые по умолчанию записи не теряются на кадрах, где их нет.
    #[test]
    fn default_hidden_entries_persist() {
        let mut legend = LegendHidden::default();
        legend.hide(["ch #1", "ch #2", "ch #3"]);

        legend.sync(ids(&["pre ch #1"]), ids(&[]));
        assert!(legend.contains("ch #2"));

        legend.sync(ids(&["pre ch #1", "ch #2"]), ids(&["ch #2", "pre ch #1"]));
        assert!(legend.contains("ch #2"));
        assert!(legend.contains("ch #1"));
        assert!(legend.contains("ch #3"));
    }
}
