#![warn(clippy::all, rust_2018_idioms)]
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use app::ProcessingStatus;
use egui::mutex::Mutex;
use numass_processing::{
    debug_trace::TraceLog,
    histogram::{HistogramParams, PointHistogram},
    postprocess::PostProcessParams,
    prepare::RepairStats,
    preprocess::{PreprocessParams, StaticPointParams},
    process::ProcessParams,
    utils::construct_filename,
    viewer::{EMPTY_POINT, PointState},
};

#[cfg(target_arch = "wasm32")]
use numass_processing::{
    query::{PointHistogramQuery, PointHistogramResult},
    storage::api_url,
};

pub mod app;
pub mod bundle_viewer;
pub mod filtered_viewer;
pub mod legend;
pub mod point_viewer;
pub mod trigger_viewer;
pub mod worker;

/// Строка [`TraceLog`] в том виде, в каком её видит консоль: `[timestamp]
/// message`; без таймстампа — просто сообщение.
pub(crate) fn trace_log_line(log: &TraceLog) -> String {
    match log.timestamp.as_deref() {
        Some(timestamp) => format!("[{timestamp}] {}", log.message),
        None => log.message.clone(),
    }
}

/// Печатает строку следа в консоль процесса: натив — в stdout, wasm —
/// в консоль браузера.
pub(crate) fn print_trace_log(line: &str) {
    #[cfg(not(target_arch = "wasm32"))]
    println!("{line}");

    #[cfg(target_arch = "wasm32")]
    web_sys::console::log_1(&wasm_bindgen::JsValue::from_str(line));
}

/// egui-тема нативных вьюверов: тёмная по умолчанию, светлая в print mode
/// ([`apply_print_mode`]). Вызывается из ui каждого вьювера раз за кадр.
pub fn set_theme(ctx: &egui::Context) {
    if numass_processing::print_mode::enabled() {
        ctx.set_visuals(egui::Visuals::light());
    } else {
        ctx.set_visuals(egui::Visuals::dark());
    }
}

/// Print mode (`--printmode`) нативных вьюверов: светлая тема, жирный текст
/// и более жирные кривые на всех графиках.
///
/// Толщина кривых берётся на себя глобальным
/// [`numass_processing::print_mode`], тема переключается раз за кадр через
/// [`set_theme`]; здесь включается флаг и устанавливается жирный вариант
/// шрифта Ubuntu (вариативный шрифт, координата `wght=700`) первым
/// шрифтом пропорциональной гарнитуры.
#[cfg(not(target_arch = "wasm32"))]
pub fn apply_print_mode(ctx: &egui::Context, enable: bool) {
    if !enable {
        return;
    }
    numass_processing::print_mode::set(true);

    use egui::epaint::text::{FontData, FontDefinitions, FontTweak, VariationCoords};

    let mut fonts = FontDefinitions::default();
    let bold = FontData::from_static(include_bytes!("../fonts/Ubuntu-VF.ttf")).tweak(FontTweak {
        coords: VariationCoords::new([(b"wght", 700.0_f32)]),
        ..Default::default()
    });
    fonts
        .font_data
        .insert("Ubuntu-VF-Bold".to_owned(), std::sync::Arc::new(bold));
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        list.insert(0, "Ubuntu-VF-Bold".to_owned());
    }
    ctx.set_fonts(fonts);
}

/// Ошибка в дереве файлов/точке в одну короткую строку (красным, моноширинным);
/// если текст многострочный — полный текст в свернутом collapsible.
pub fn error_label(ui: &mut egui::Ui, error: &impl std::fmt::Display) {
    let full_text = error.to_string();
    let first_line = full_text.lines().next().unwrap_or_default();
    if full_text.lines().count() > 1 {
        egui::CollapsingHeader::new(
            egui::RichText::new(first_line)
                .small()
                .monospace()
                .color(ui.visuals().error_fg_color),
        )
        .id_salt(&full_text)
        .default_open(false)
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(&full_text)
                    .small()
                    .monospace()
                    .color(ui.visuals().error_fg_color),
            );
        });
    } else {
        ui.label(
            egui::RichText::new(first_line)
                .small()
                .monospace()
                .color(ui.visuals().error_fg_color),
        )
        .on_hover_text(&full_text);
    }
}

/// `download` JS-функция, доступная в wasm-контексте: сохраняет текстовый
/// файл на диск браузера.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    fn download(filename: &str, text: &str);
}

/// Isomorphic text file save
///
/// - Native: method will save file to `$save_folder/$name` via fs
/// - WASM: method will download file via browser
///
/// Method will try to extract set name (parent folder) and run name (parent of parent folder).
/// On success filename will be like `{run_name}-{set_name}-{name}.{pref_ext}`. On failure it will use just `{name}`.
///
/// # Arguments
///
/// * `save_folder` - Directory where the file should be saved (on wasm side can be any).
/// * `name` - Desired filename (preferred without extension).
/// * `pref_ext` - Optional desired file extension (if None - nothing will be added).
/// * `content` - Text file content.
pub fn save_text_file(save_folder: &Path, name: &str, pref_ext: Option<&str>, content: &str) {
    #[cfg(target_arch = "wasm32")]
    let _ = save_folder;
    #[cfg(target_arch = "wasm32")]
    let save_folder = PathBuf::new(); // ensure correctness

    let filename = construct_filename(name, pref_ext);

    let mut filepath = PathBuf::from(save_folder);
    filepath.push(filename);

    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::write(filepath, content).unwrap();
    }
    #[cfg(target_arch = "wasm32")]
    download(filepath.to_str().unwrap(), content);
}

/// Данные, разложенные по чанкам, плюс статистика таймстампов.
pub(crate) struct ChunkedData<T> {
    pub(crate) chunks: Vec<T>,
    pub(crate) stats: RepairStats,
}

/// Program version, taken from the crate metadata at build time.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `true` when the program was built from a working tree that had uncommitted
/// changes to tracked files.
pub fn is_dirty() -> bool {
    matches!(option_env!("GIT_DIRTY"), Some("1"))
}

/// Draws a small, left-aligned label with the program version under a plot.
/// When the build came from a dirty working tree, an additional marker is
/// shown; hovering the version reveals the exact commit (`git describe`).
pub fn version_label(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("v{VERSION}")).small().weak())
            .on_hover_text(format!(
                "git: {}",
                option_env!("GIT_DESCRIBE").unwrap_or("unknown")
            ));

        if is_dirty() {
            ui.label(
                egui::RichText::new("uncommitted changes")
                    .small()
                    .color(egui::Color32::from_rgb(220, 160, 0)),
            )
            .on_hover_text("the working tree had uncommitted changes when this version was built");
        }
    });
}

/// Increment processed files counter and reset it if it is finished.
pub fn inc_status(status: Arc<Mutex<ProcessingStatus>>) {
    let mut status = status.lock();
    status.processed += 1;
    if status.processed == status.total {
        *status = ProcessingStatus {
            running: false,
            total: 0,
            processed: 0,
        }
    }
}

/// Направление навигации стрелками по позиции листания (чанк/событие).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ArrowNav {
    Prev,
    Next,
}

/// Стрелки ←/→ листают позицию, только когда курсор над графиком или над
/// самим слайдером позиции; в остальном приложении клавиши не перехватываются.
/// `slider.has_focus()` гасит двойной шаг: сфокусированный (через Tab) слайдер
/// egui сам шагает теми же стрелками.
pub(crate) fn arrow_nav_on_hover(
    ui: &egui::Ui,
    slider: &egui::Response,
    plot: &egui::Response,
) -> Option<ArrowNav> {
    if slider.has_focus() {
        return None;
    }
    if !(slider.contains_pointer() || plot.contains_pointer()) {
        return None;
    }
    // consume_key: забираем нажатие из пула событий, чтобы оно не всплыло
    // повторно у других потребителей того же кадра.
    ui.input_mut(|i| {
        if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
            Some(ArrowNav::Prev)
        } else if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
            Some(ArrowNav::Next)
        } else {
            None
        }
    })
}

pub async fn process_point(
    filepath: PathBuf,
    preprocess: PreprocessParams,
    process: ProcessParams,
    post_process: PostProcessParams,
    histogram: HistogramParams,
) -> Option<PointState> {
    let modified = numass_processing::storage::load_modified_time(filepath.clone()).await;
    Some(
        load_point_state(
            &filepath,
            preprocess,
            process,
            post_process,
            histogram,
            modified,
        )
        .await,
    )
}

async fn load_point_state(
    filepath: &Path,
    preprocess: PreprocessParams,
    process: ProcessParams,
    post_process: PostProcessParams,
    histogram: HistogramParams,
    modified: Option<std::time::SystemTime>,
) -> PointState {
    // Ошибка пайплайна (скриптовый шаг) — не паника: вьюер показывает её
    // пользователю в дереве файлов и не падает.
    match load_histogram(filepath, preprocess, process, post_process, histogram).await {
        Ok(Some((histogram, point))) => point_from_histogram(histogram, point, modified),
        Ok(None) => EMPTY_POINT,
        Err(err) => PointState {
            opened: true,
            modified,
            error: Some(err),
            ..EMPTY_POINT
        },
    }
}

fn point_from_histogram(
    histogram: PointHistogram,
    point: StaticPointParams,
    modified: Option<std::time::SystemTime>,
) -> PointState {
    let counts = Some(histogram.events_all(None));
    PointState {
        opened: true,
        histogram: Some(histogram),
        preprocess: Some(point),
        modified,
        counts,
        error: None,
    }
}

/// Нативно события читаются с диска и складываются в гистограмму здесь.
#[cfg(not(target_arch = "wasm32"))]
async fn load_histogram(
    filepath: &Path,
    preprocess: PreprocessParams,
    process: ProcessParams,
    post_process: PostProcessParams,
    histogram: HistogramParams,
) -> Result<Option<(PointHistogram, StaticPointParams)>, String> {
    use numass_processing::utils::events_to_histogram;

    let events = numass_processing::storage::process_point(
        filepath,
        &preprocess,
        &process,
        Some(&post_process),
    )
    .await
    .map_err(|err| err.to_string())?;

    Ok(events.and_then(|(_, events)| {
        events.map(|(events, point)| (events_to_histogram(events, histogram), point))
    }))
}

/// Веб не тянет события: сервер считает гистограмму и отдаёт только её.
#[cfg(target_arch = "wasm32")]
async fn load_histogram(
    filepath: &Path,
    preprocess: PreprocessParams,
    process: ProcessParams,
    post_process: PostProcessParams,
    histogram: HistogramParams,
) -> Result<Option<(PointHistogram, StaticPointParams)>, String> {
    use numass_processing::error::LoadPointError;

    let query = PointHistogramQuery {
        preprocess,
        process,
        postprocess: Some(post_process),
        histogram,
    }
    .to_query_string();
    let response = gloo::net::http::Request::get(&format!(
        "{}?{query}",
        api_url("api/process/histogram", filepath)
    ))
    .send()
    .await
    .map_err(|err| LoadPointError::Http(err.to_string()).to_string())?;

    let status = response.status();
    if status != 200 {
        let text = response.text().await.unwrap_or_default();
        return Err(
            LoadPointError::Http(format!("process/histogram: HTTP {status}: {text}")).to_string(),
        );
    }

    let decoded: Option<PointHistogramResult> = response
        .json()
        .await
        .map_err(|err| LoadPointError::Http(format!("json body: {err}")).to_string())?;
    Ok(decoded.map(|result| (result.histogram, result.point)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_log_line_keeps_message_and_prefixes_timestamp() {
        assert_eq!(
            trace_log_line(&TraceLog::new("overflow ch 2")),
            "overflow ch 2"
        );
        assert_eq!(
            trace_log_line(&TraceLog::new("overflow ch 2").at("120")),
            "[120] overflow ch 2"
        );
    }
}
