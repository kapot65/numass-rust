//! Проверка print mode на живом egui (без окна): точки на графике должны
//! становиться жирнее при включённом флаге.

use egui_plot::{Plot, Points};

fn collect_marker_radii(ctx: &egui::Context) -> Vec<f32> {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        )),
        ..egui::RawInput::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        numass_viewers::set_theme(&ctx);

        egui::CentralPanel::default().show(ui, |ui| {
            Plot::new("test").show(ui, |plot_ui| {
                // Точное место рисования точек из bundle-viewer:
                plot_ui.points(
                    Points::new("ch #1", vec![[100.0, 50.0], [200.0, 20.0]])
                        .radius(numass_processing::print_mode::radius(3.0)),
                );
            });
        });
    });
    let shapes = std::mem::take(&mut out.shapes);
    let _ = out.drop_without_applying_deltas();

    shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Circle(circle) => Some(circle.radius),
            _ => None,
        })
        .collect()
}

#[test]
fn printmode_thickens_plot_points() {
    let ctx = egui::Context::default();

    numass_processing::print_mode::set(false);
    assert_eq!(collect_marker_radii(&ctx), vec![3.0, 3.0]);

    // Как это делает флаг --printmode в бинарниках вьюверов:
    numass_viewers::apply_print_mode(&ctx, true);
    assert_eq!(collect_marker_radii(&ctx), vec![6.0, 6.0]);

    // На светлом фоне print mode белый порог триггера не виден: палитра
    // режима красит его чёрным.
    assert_eq!(
        numass_processing::palette::palette().trigger.to_color32(),
        egui::Color32::BLACK
    );
}
